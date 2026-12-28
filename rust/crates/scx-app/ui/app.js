// scx : centre de contrôle de la flotte. Les données viennent de l'app (Rust) par invoke ; tout se met à jour seul.
"use strict";

const tauri = window.__TAURI__;
try { tauri.app.getVersion().then((v) => { etat.numeroVersion = v; }); } catch (e) {}
document.documentElement.classList.toggle("sans-animations", localStorage.getItem("pref:animations") === "non");
// Version web (la ferme sert l'app sous /app/, web.js) : mêmes pages, commandes passées à l'API de la ferme
const WEB = !tauri && !!window.scxWeb;
// écran de la fiche dans une vue séparée (plus bas : placerVueEcran)
// Windows : une iframe suffit, WebView2 (Chromium) lui donne déjà son propre processus
const WINDOWS = window.SCX_OS === "windows";
document.documentElement.classList.toggle("windows", WINDOWS);
// posée sur l'écran d'accueil d'un iPhone (« Sur l'écran d'accueil ») : plein écran, sans les barres de Safari
document.documentElement.classList.toggle("posee", navigator.standalone === true);
const VUE_SEPAREE = !!tauri && !WEB && !WINDOWS;
// Écran étroit (téléphone, surtout la version web à distance) : barre d'onglets en bas, pages sur une colonne,
// menus en feuille qui monte du bas
const ETROIT = matchMedia("(max-width: 760px)");
const mobile = () => ETROIT.matches;
// au doigt, le menu d'un iPhone s'ouvre par un appui long : les textes qui disent « clic droit » le disent
const tactile = matchMedia("(pointer: coarse)").matches;

const vueEcran = { url: "", ouverte: false, cle: "", image: false, coin: -1, attenteCliche: null, depuis: 0, montree: false };
const ecranFiche = () => document.querySelector(".cadre .place-ecran, .cadre iframe");
// Journal de l'app (~/.config/scx/app.log) : gardé sur l'ordinateur, envoyé seulement si l'aide à distance est acceptée
const noter = (texte) => { if (tauri) tauri.core.invoke("journal_app", { texte: String(texte) }).catch(() => {}); };
// Chaque commande qui échoue ou traîne y laisse une ligne : son nom et l'iPhone visé, jamais les autres arguments
// (mots de passe, codes). Une même erreur répétée (ferme arrêtée, lue toutes les 2 s) n'y est qu'une fois par minute.
const echecsNotes = new Map();
function noterCommande(cmd, args, depuis, erreur) {
  const ms = Math.round(performance.now() - depuis);
  if (!erreur && ms < 3000) return;
  const quoi = [cmd, ...["machine", "tel", "action", "op", "mode"].map((k) => args?.[k]).filter((x) => typeof x === "string")].join(" ");
  const cle = quoi + (erreur ?? ""), avant = echecsNotes.get(cle);
  if (avant && depuis - avant < 60000) return;
  if (echecsNotes.size > 200) echecsNotes.clear();
  echecsNotes.set(cle, depuis);
  noter(`commande ${quoi} : ${erreur !== undefined ? `échec, ${erreur}` : "lente"} (${ms} ms)`);
}
function invoke(cmd, args) {
  if (!tauri) return WEB ? window.scxWeb.invoke(cmd, args) : Promise.reject("hors de l'app ios-scrcpy");
  const depuis = performance.now(), r = tauri.core.invoke(cmd, args);
  r.then(() => noterCommande(cmd, args, depuis), (e) => noterCommande(cmd, args, depuis, String(e)));
  return r;
}
addEventListener("error", (e) => noter(`erreur ${e.message} à ${String(e.filename || "").split("/").pop()}:${e.lineno}:${e.colno} ${e.error?.stack || ""}`));
addEventListener("unhandledrejection", (e) => noter(`erreur sans suite : ${e.reason?.stack || e.reason}`));
const ouvrirLien = (url) => (tauri ? tauri.opener.openUrl(url) : window.open(url));

// ---------------------------------------------------------------- icônes au trait
// Icônes Lucide (licence ISC) : ui/icones.js, partagé avec l'app de l'iPhone (crates/scx-iphone)
const I = window.ICONES_TRAIT;
const ic = (n, cls = "") => `<svg class="i ${cls}" viewBox="0 0 24 24">${I[n]}</svg>`;
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
const cleDe = (udid) => String(udid || "").replace(/-/g, "").toUpperCase();

// Identifiants Apple → noms
const MODELES = {
  "iPhone12,1": "iPhone 11", "iPhone12,3": "iPhone 11 Pro", "iPhone12,5": "iPhone 11 Pro Max", "iPhone12,8": "iPhone SE (2e gén.)",
  "iPhone13,1": "iPhone 12 mini", "iPhone13,2": "iPhone 12", "iPhone13,3": "iPhone 12 Pro", "iPhone13,4": "iPhone 12 Pro Max",
  "iPhone14,4": "iPhone 13 mini", "iPhone14,5": "iPhone 13", "iPhone14,2": "iPhone 13 Pro", "iPhone14,3": "iPhone 13 Pro Max",
  "iPhone14,6": "iPhone SE (3e gén.)", "iPhone14,7": "iPhone 14", "iPhone14,8": "iPhone 14 Plus", "iPhone15,2": "iPhone 14 Pro",
  "iPhone15,3": "iPhone 14 Pro Max", "iPhone15,4": "iPhone 15", "iPhone15,5": "iPhone 15 Plus", "iPhone16,1": "iPhone 15 Pro",
  "iPhone16,2": "iPhone 15 Pro Max", "iPhone17,3": "iPhone 16", "iPhone17,4": "iPhone 16 Plus", "iPhone17,1": "iPhone 16 Pro",
  "iPhone17,2": "iPhone 16 Pro Max", "iPhone17,5": "iPhone 16e",
};
const modele = (id) => MODELES[id] || id || "";

// ---------------------------------------------------------------- état
const etat = {
  boites: {}, vuOk: {}, redemarrages: {}, allumages: {}, extinctions: {}, verrouAvant: {}, allumeA: {}, vuCarte: {},
  vue: "flotte", machine: null, tel: null, arrivee: null, etape: 0,
  flotte: [], lu: false, apple: null, appleErreur: null, appleLu: 0, outils: null,
  vignettes: {}, infos: {}, tests: {}, occupe: {}, tuto: { os: "mac", compte: "avec" },
  directs: {}, sourcesDirect: {}, sombre: {}, relueSombre: {}, sombreDirect: {}, cliches: {}, directCartes: localStorage.getItem("directCartes") !== "non", directEnCours: {},
  cle: { chemin: "", id: "", emetteur: "", resultat: null, erreur: null, verif: false },
  renommage: null,
  notifier: JSON.parse(localStorage.getItem("notifier") || "[]"),
};

// Tonalité : ok (prêt), info (quelqu'un regarde, démarre), warn (action, attente), bad (problème)
function ton(t) {
  // bleu : l'iPhone ouvert ici, dans la fiche (pas « regardé » par une carte, qui rendait tout bleu)
  if (etat.vue === "tel" && etat.machine === t.machine && etat.tel === t.nom) return "info";
  if (t.etat === "prêt") return "ok";
  if (["en panne", "clignote"].includes(t.etat)) return "bad";
  if (["attend Apple", "recherche"].includes(t.etat)) return "warn";
  if (["démarrage", "en file"].includes(t.etat) || (t.etat === "débranché" && t.wifi)) return "info";
  return "neutre";
}
// Démarrage d'une session, étape par étape (étapes lues dans son journal par la ferme)
const ETAPES_DEMARRAGE = ["Connexion à l'iPhone", "Doigt (HID)", "Lancement de WDA", "Image de l'écran"];
function suiviDemarrage(t) {
  if (t.etat === "en file") return `<div class="suivi-dem">${ic("sablier")}<b>En file</b><small>un iPhone démarre à la fois, son tour arrive</small></div>`;
  const n = Math.max(1, t.etape || 1);
  return `<div class="suivi-dem"><b>Démarrage${t.depuis != null ? ` · ${t.depuis} s` : ""}</b><ol>${ETAPES_DEMARRAGE.map((e, i) =>
    `<li class="${i + 1 < n ? "fait" : i + 1 === n ? "dem-actif" : ""}">${i + 1 < n ? ic("coche") : i + 1 === n ? ic("relance", "tourne") : `<span class="pt-dem"></span>`}<span>${e}</span></li>`).join("")}</ol>
    ${t.depuis > 60 ? `<small>plus long que d'habitude : la ferme relancera seule si ça bloque</small>` : ""}</div>`;
}
function libelle(t) {
  if (t.regardee) return "En direct";
  const e = t.etat || "";
  if (e === "débranché") return t.wifi ? "Joignable en Wi-Fi" : "Liaison USB perdue";
  return e.charAt(0).toUpperCase() + e.slice(1);
}
function details(t) {
  const m = t.mesures || {};
  const morceaux = [libelle(t)];
  if (m.batterie != null && t.etat !== "débranché") morceaux.push(`${m.batterie} %`);
  if (m.temperature != null) morceaux.push(`${Math.round(m.temperature)}°`);
  return morceaux.join(" · ");
}

const machinesOk = () => etat.flotte.filter((m) => m.ok);
function telephones(machine) {
  const tous = [];
  for (const m of machinesOk()) {
    if (machine && m.machine !== machine) continue;
    for (const t of m.ferme.telephones || []) tous.push({ ...t, machine: m.machine });
  }
  return tous;
}
const trouverTel = (machine, nom) => telephones(machine).find((t) => t.nom === nom);

// Les iPhones en route : adoption (Se fier, mode développeur…) puis Apple (inscription, traitement, signature)
function arrivees() {
  const liste = [];
  for (const m of machinesOk()) {
    for (const [cle, a] of Object.entries(m.ferme.nouveaux || {})) liste.push({ ...a, cle, machine: m.machine, adoption: a });
    for (const [cle, a] of Object.entries(m.ferme.attente_apple || {})) {
      // même iPhone suivi par deux fermes (passé de l'une à l'autre) : garder la date d'inscription la plus ancienne
      const deja = liste.find((x) => x.cle === cle);
      if (deja) {
        if (deja.apple && a.inscrit && (!deja.apple.inscrit || Date.parse(a.inscrit) < Date.parse(deja.apple.inscrit))) deja.apple = { ...deja.apple, inscrit: a.inscrit };
        continue;
      }
      const t = (m.ferme.telephones || []).find((x) => cleDe(x.udid) === cle);
      // déjà prêt (CoreDevice ou captures) : l'iPhone sert pendant qu'Apple le traite, sa fiche suit la signature
      if (t && t.etat === "prêt" && !a.erreur) continue;
      const mes = (t && t.mesures) || {};
      liste.push({ cle, machine: m.machine, apple: a, nom: a.nom || (t && t.nom), udid: a.udid, modele: mes.modele, ios: mes.ios });
    }
    // Après Apple : WDA s'installe puis se lance, jusqu'au premier « prêt »
    for (const [cle, h] of Object.entries(m.ferme.arrivees || {})) {
      if (h.fini || liste.some((x) => x.cle === cle)) continue;
      const t = (m.ferme.telephones || []).find((x) => cleDe(x.udid) === cle);
      if (!t) continue;
      const mes = t.mesures || {};
      liste.push({ cle, machine: m.machine, installation: true, nom: t.nom, udid: t.udid, modele: mes.modele, ios: mes.ios, tel: t });
    }
  }
  for (const a of liste) {
    const m = machinesOk().find((x) => x.machine === a.machine);
    a.histoire = (m && m.ferme.arrivees && m.ferme.arrivees[a.cle]) || null;
    a.tel = a.tel || (m && (m.ferme.telephones || []).find((x) => cleDe(x.udid) === a.cle)) || null;
    if (a.tel) a.nom = a.tel.nom;
  }
  return liste;
}
const demandeGeste = (a) => !!(a.adoption && /Se fier|mode développeur/.test(a.adoption.texte || "") && !/touché|activé/.test(a.adoption.texte || ""));

// Bas du clic droit : ports (demandé / reçu, et celui de l'adresse s'il diffère), moteur, iOS, UDID, processus.
// Couleur, capacité, puce, référence… : ce que la ferme a lu de l'iPhone (lockdown + UDID)
function lignesDetails(d) {
  if (!d) return [];
  const l = [];
  const nomCouleur = d.couleur || (d.couleur_code ? "code " + d.couleur_code : "");
  if (nomCouleur) l.push(["Couleur", `${d.couleur_hex ? `<i class="pastille-couleur" style="background:${esc(d.couleur_hex)}"></i>` : ""}${esc(nomCouleur)}`]);
  const cap = d.stockage_go ?? d.capacite_go;
  if (cap) l.push(["Capacité", `${cap >= 1024 ? cap / 1024 + " To" : cap + " Go"}`]);
  if (d.puce) l.push(["Puce", esc(d.puce)]);
  if (d.reference) l.push(["Référence", esc(d.reference) + (d.vente ? ` · ${esc(d.vente)}` : "")]);
  if (d.region) l.push(["Vendu pour", esc(d.region)]);
  if (d.fabrication) l.push(["Fabriqué", esc(d.fabrication)]);
  if (d.serie) l.push(["N° de série", `<span class="selectionnable">${esc(d.serie)}</span>`]);
  return l;
}
// Fiche matériel en pastilles à icône (couleur, capacité, puce, référence, région, fabrication, série) : en-tête de l'arrivée
function ficheMateriel(d) {
  if (!d) return "";
  const p = [];
  const pa = (icone, titre, v, cls = "") => p.push(`<span class="fiche-p ${cls}" title="${esc(titre)}">${ic(icone)}<span class="v">${v}</span></span>`);
  const nomCouleur = d.couleur || (d.couleur_code ? "code " + d.couleur_code : "");
  if (nomCouleur) pa("peinture", "Couleur", `${d.couleur_hex ? `<i class="pastille-couleur" style="background:${esc(d.couleur_hex)}"></i>` : ""}${esc(nomCouleur)}`);
  const cap = d.stockage_go ?? d.capacite_go;
  if (cap) pa("disque", "Capacité", cap >= 1024 ? cap / 1024 + " To" : cap + " Go");
  if (d.puce) pa("puce", "Puce", esc(d.puce));
  if (d.reference) pa("etiquette", "Référence" + (d.vente ? " · " + d.vente : ""), esc(d.reference) + (d.vente ? `<em>${esc(d.vente)}</em>` : ""));
  if (d.region) pa("globe", "Vendu pour : " + d.region, esc(String(d.region).replace(/\s*\(.*\)\s*$/, "")));
  if (d.fabrication) pa("usine", "Fabriqué", esc(d.fabrication));
  if (d.serie) pa("codebarre", "N° de série", `<span class="selectionnable mono">${esc(d.serie)}</span>`);
  return p.length ? `<div class="fiche-mat">${p.join("")}</div>` : "";
}
function infosTel(t) {
  const l = [];
  const mes = t.mesures || {};
  if (t.port) {
    const pris = t.port_voulu && t.port_voulu !== t.port;
    l.push(["Port", pris ? `<span class="warn">${t.port}</span> · demandé ${t.port_voulu} (pris)` : `${t.port}`]);
  } else if (t.port_voulu) l.push(["Port", `${t.port_voulu}`]);
  let adresse = null;
  try { adresse = t.url ? new URL(t.url) : null; } catch {}
  if (adresse && adresse.port && +adresse.port !== t.port) l.push(["Adresse", `${esc(adresse.protocol.replace(":", ""))} :${esc(adresse.port)}`]);
  l.push(["Session", `${t.moteur === "python" ? "Python (V1)" : "Rust"}${t.pid ? ` · pid ${t.pid}` : ""}`]);
  if (mes.modele || mes.ios) l.push(["iPhone", [MODELES[mes.modele] || mes.modele, mes.ios && `iOS ${mes.ios}`].filter(Boolean).map(esc).join(" · ")]);
  l.push(...lignesDetails((etat.infos[t.machine + "/" + t.nom] || {}).infos));
  if (t.udid) l.push(["UDID", `<span class="udid" title="${esc(t.udid)}">${esc(t.udid)}</span>`]);
  if (t.relances) l.push(["Relances", `${t.relances}`]);
  return `<div class="infos-tel">${l.map(([k, v]) => `<span>${k}</span><b>${v}</b>`).join("")}</div>`;
}
function duree(s) {
  s = Math.max(0, Math.round(s));
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min`;
  return `${Math.floor(s / 3600)} h ${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}`;
}
const depuis = (iso) => duree(Date.now() / 1000 - Date.parse(iso) / 1000);

// ---------------------------------------------------------------- barre latérale
let navAvant = null;
// Groupes dépliables du menu : « flotte » et « m:<machine> ». Sur la fiche d'un iPhone, seul son groupe est ouvert.
const deplies = new Set(JSON.parse(localStorage.getItem("navDeplies") || "[]"));
const ouvertNav = (k) => deplies.has(k);
let navAuto = null; // groupe ouvert seulement parce qu'un de ses iPhones est affiché
const garderDeplies = () => localStorage.setItem("navDeplies", JSON.stringify([...deplies]));
let navFige = 0;
function listeNav(k, tels, avecMachine) {
  const ligne = (t) => `<a class="tel-nav ${etat.vue === "tel" && etat.machine === t.machine && etat.tel === t.nom ? "actif" : ""}" data-m="${esc(t.machine)}" data-tel="${esc(t.nom)}" title="${esc(t.nom)}${avecMachine ? " · " + esc(t.machine) : ""} · ${esc(libelle(t))}"><span class="pt ${ton(t)}"></span><span class="nom-nav">${esc(t.nom)}</span></a>`;
  const vus = pref("masquerAttente") ? tels.filter((t) => !enAttente(t)) : tels, caches = tels.length - vus.length;
  return `<div class="sous-nav ${ouvertNav(k) ? "ouvert" : ""}" data-groupe="${esc(k)}"><div>${vus.length ? vus.map(ligne).join("") : caches ? "" : `<span class="vide-nav">Aucun iPhone</span>`}${caches ? `<span class="vide-nav caches-nav" title="${caches} iPhone${caches > 1 ? "s" : ""} non monté${caches > 1 ? "s" : ""} masqué${caches > 1 ? "s" : ""}">${ic("oeil")}${caches} masqué${caches > 1 ? "s" : ""}</span>` : ""}</div></div>`;
}
const fleche = (k) => `<button class="deplier ${ouvertNav(k) ? "ouvert" : ""}" data-deplier="${esc(k)}" title="Afficher les iPhones" aria-label="Afficher les iPhones">${ic("chevron")}</button>`;
// L'entrée active visible : un iPhone dans un groupe replié ne compte pas, sa machine (ou la flotte) le remplace
function actifNav(liens) {
  const tous = [...liens.querySelectorAll("a.actif")];
  const visible = tous.find((a) => !a.closest(".sous-nav:not(.ouvert)"));
  if (visible) return visible;
  const a = tous[0];
  if (!a) return null;
  const k = a.dataset.m ? "m:" + a.dataset.m : null;
  const ligne = k && liens.querySelector(`.sous-nav[data-groupe="${CSS.escape(k)}"]`)?.previousElementSibling;
  return ligne?.querySelector("a") || null;
}
// Place d'un lien dans le menu (rectangle à l'écran ramené au menu : juste même dans un groupe déplié)
function placeNav(a) {
  const nav = document.getElementById("nav"), r = a.getBoundingClientRect(), n = nav.getBoundingClientRect();
  return { top: r.top - n.top + nav.scrollTop, height: r.height, left: r.left - n.left, width: r.width };
}
const traduire = (e) => { if (window.traduireDom) window.traduireDom(e); return e; };
// Met « vieux » à l'image de « neuf » en gardant les éléments qui restent (survol, transitions, focus) :
// remplacer tout le HTML faisait perdre le survol à WebKit, la flèche disparaissait jusqu'au prochain mouvement.
function morph(vieux, neuf) {
  // ce qui est affiché est déjà dans la langue de l'app : « neuf » aussi, sinon tout paraît changé à chaque rendu
  traduire(neuf);
  fondre(vieux, neuf);
}
function fondre(vieux, neuf) {
  const a = [...vieux.childNodes], b = [...neuf.childNodes];
  for (let i = 0; i < b.length; i++) {
    const x = a[i], y = b[i];
    if (!x) { vieux.appendChild(y.cloneNode(true)); continue; }
    if (x.nodeType !== y.nodeType || x.nodeName !== y.nodeName) { vieux.replaceChild(y.cloneNode(true), x); continue; }
    if (x.nodeType === 3) { if (x.nodeValue !== y.nodeValue) x.nodeValue = y.nodeValue; continue; }
    if (x.nodeType !== 1) continue;
    if (x.outerHTML === y.outerHTML) continue;
    // bloc tenu par son propre code (journal en direct) : gardé tel quel tant qu'il sert au même iPhone
    if (x.dataset.garder && x.dataset.garder === y.dataset.garder) continue;
    for (const at of [...x.attributes]) if (!y.hasAttribute(at.name)) x.removeAttribute(at.name);
    for (const at of [...y.attributes]) if (x.getAttribute(at.name) !== at.value) x.setAttribute(at.name, at.value);
    if (x.tagName === "svg") { if (x.innerHTML !== y.innerHTML) x.innerHTML = y.innerHTML; continue; }
    fondre(x, y);
  }
  for (let i = a.length - 1; i >= b.length; i--) a[i].remove();
}
function rendreNav() {
  const tels = telephones();
  const aTraiter = tels.filter((t) => ton(t) === "bad").length + arrivees().length;
  const lien = (attrs, actif, icone, texte, n, alerte) =>
    `<a ${attrs} title="${esc(texte)}" class="${actif ? "actif" : ""}">${icone}<span>${esc(texte)}</span>${n !== undefined ? `<span class="n ${alerte ? "alerte" : ""}">${n}</span>` : ""}</a>`;
  const plusieurs = new Set(tels.map((t) => t.machine)).size > 1;
  let h = `<div class="marque">ios-scrcpy</div>`;
  h += lien(`data-palette`, false, ic("loupe"), "Ouvrir un iPhone") + `<h6>Vue</h6>`;
  h += `<div class="ligne-nav">${lien(`data-vue="flotte"`, etat.vue === "flotte" && !etat.machine, ic("grille"), "Toute la flotte", tels.length)}${fleche("flotte")}</div>` + listeNav("flotte", tels, plusieurs);
  const pannesNav = tels.filter((t) => ton(t) === "bad").length;
  h += lien(`data-vue="traiter"`, etat.vue === "traiter", ic("suivi"), "Suivi", aTraiter || undefined, pannesNav > 0);
  const setups = machinesOk().map((m) => m.ferme.setup).filter((s) => s?.en_cours), aToi = setups.some((s) => s.tels.some((t) => t.etat === "a_toi"));
  if (machinesSetup().length) h += lien(`data-vue="setup"`, etat.vue === "setup", ic("cle_molette"), "Setup", setups.length ? (aToi ? "à toi" : avanceSetup(setups[0]) + " %") : undefined, aToi);
  h += `<h6>Machines</h6>`;
  for (const m of etat.flotte) {
    // ce Mac : affiché dès que sa ferme est activée (même pendant son démarrage), sinon caché
    if (!m.ok && !m.hote && !etat.fermeLocale?.active) continue;
    if (m.ok && !m.hote && etat.fermeLocale) delete etat.fermeLocale.depuis;
    const liste = m.ok ? m.ferme.telephones || [] : [];
    const demarre = !m.ok && (m.attente || redemarrage(m) !== null);
    const pt = demarre ? "info" : s_eteint(m) ? "off" : !m.ok ? "bad" : liste.some((t) => ton(t) === "bad") ? "warn" : "ok";
    const k = "m:" + m.machine;
    let ligne = lien(`data-vue="flotte" data-machine="${esc(m.machine)}"`, etat.vue === "flotte" && etat.machine === m.machine, `<span class="pt ${pt} ${demarre ? "pulse" : ""}"></span>`, m.machine, m.ok ? liste.length : demarre ? "…" : "—");
    // ferme pas à jour (son code diffère de celui de l'app) : une flèche bleue à côté du nom, un clic la met à jour
    if (majServeurDispo(m) || etat.majSrv[m.machine]) {
      const enCours = etat.majSrv[m.machine];
      // en cours : un cercle qui se remplit avec l'avancement (téléchargement, compilation, redémarrage)
      // anneau en dégradé conique : part de midi, tourne dans le sens des aiguilles d'une montre ; à 100 % disque plein
      const cercle = (p) => p >= 100 ? `<span class="anneau-maj fini">${ic("coche")}</span>` : `<span class="anneau-maj" style="--p:${Math.max(2, Math.min(99, p))}"></span>`;
      ligne = ligne.replace(`<span>${esc(m.machine)}</span>`, `<span>${esc(m.machine)}</span><button type="button" class="maj-srv" data-maj-serveur="${esc(m.machine)}" data-etat="${enCours ? "encours" : ""}" title="${esc(enCours ? `Mise à jour ${enCours.pct} % : ${enCours.texte}` : "Pas à jour : clique pour mettre " + m.machine + " à jour")}">${enCours ? cercle(enCours.pct) : ic("fleche-bas")}</button>`);
    }
    h += `<div class="ligne-nav">${ligne}${m.ok ? fleche(k) : ""}</div>`;
    // nouveaux iPhones en cours d'arrivée : en jaune sous la machine, visibles même groupe replié
    // aussi ceux qui attendent ton accord (Mac personnel) : rien ne se fait dessus, mais on les voit
    for (const a of arrivees().filter((x) => x.machine === m.machine && x.adoption)) {
      const geste = demandeGeste(a), quoi = a.adoption.accord === false ? "à ajouter" : /Se fier/.test(a.adoption.texte || "") ? "« Se fier »" : /mode développeur/.test(a.adoption.texte || "") ? "mode développeur" : "préparation";
      h += `<a class="nouveau-nav ${geste ? "geste" : ""} ${etat.vue === "arrivee" && etat.arrivee === a.cle ? "actif" : ""}" data-arrivee="${esc(a.cle)}" title="${esc((a.nom || "Nouvel iPhone") + " : " + (a.adoption.texte || ""))}"><span class="pt"></span><span>${esc(a.nom || "Nouvel iPhone")}</span><small>${esc(quoi)}</small></a>`;
    }
    if (m.ok) h += listeNav(k, liste.map((t) => ({ ...t, machine: m.machine })), false);
  }
  if (!WEB) h += lien(`data-vue="serveurs"`, etat.vue === "parametres" && etat.onglet === "serveurs", ic("plus"), "Ajouter un serveur");
  h += `<div class="bas-nav"></div>`;
  if (etat.majApp) h += `<a class="maj-nav" title="${esc(etat.majApp.texte)}">${ic("relance", "tourne")}<span>${esc(etat.majApp.texte)}</span><span class="n">${etat.majApp.pct} %</span></a>`;
  else if (etat.maj?.disponible) h += `<a class="maj-nav" data-maj title="Version ${esc(etat.maj.actuelle)} installée : la ${esc(etat.maj.version)} est sortie. L'app se télécharge, se remplace et se rouvre.">${ic("fleche-bas")}<span>Mettre à jour</span><span class="n">${esc(etat.maj.version)}</span></a>`;
  const f = faitsAssistant(), reste = f.filter((x) => !x).length;
  if (!WEB) h += lien(`data-vue="assistant" data-etape="${reste ? f.findIndex((x) => !x) : -1}"`, etat.vue === "assistant", ic("fusee"), "Mise en route", reste || undefined, reste > 0);
  h += lien(`data-vue="tutoriels"`, etat.vue === "tutoriels", ic("livre"), "Tutoriels");
  h += lien(`data-vue="parametres" data-onglet-vise="general"`, etat.vue === "parametres" && etat.onglet !== "serveurs", ic("reglages"), "Paramètres");
  rendreOngletsMobile(aTraiter, pannesNav > 0);
  // Les liens sont redessinés, le fond de l'entrée active est un élément à part qui reste : il glisse sans
  // jamais repartir de zéro, même si la barre est redessinée pendant son mouvement.
  const nav = document.getElementById("nav");
  let liens = document.getElementById("nav-liens"), fond = nav.querySelector(".surligne");
  if (!liens) { nav.innerHTML = `<div class="surligne"></div><div id="nav-liens"></div>`; liens = document.getElementById("nav-liens"); fond = nav.querySelector(".surligne"); }
  if (Date.now() < navFige) return; // un groupe se déplie : pas de redessin pendant son animation
  if (liens.innerHTML !== h) { const t = document.createElement("div"); t.innerHTML = h; morph(liens, t); }
  const actif = actifNav(liens);
  if (!actif) { fond.style.opacity = 0; navAvant = null; return; }
  const ou = placeNav(actif);
  const premiere = !navAvant;
  if (premiere) fond.style.transition = "none";
  Object.assign(fond.style, { top: ou.top + "px", height: ou.height + "px", left: ou.left + "px", width: ou.width + "px", opacity: 1 });
  if (premiere) { fond.offsetHeight; fond.style.transition = ""; }
  navAvant = ou;
}

// Téléphone : les entrées principales en bas, à portée du pouce (les iPhones sont sur la flotte, les machines
// en haut de la flotte)
function rendreOngletsMobile(aTraiter, alerte) {
  let barre = document.getElementById("onglets-mobile");
  if (!barre) { barre = document.createElement("div"); barre.id = "onglets-mobile"; barre.setAttribute("role", "navigation"); barre.setAttribute("aria-label", "Pages"); document.body.appendChild(barre); }
  const o = (attrs, actif, icone, texte, n) =>
    `<a ${attrs} class="${actif ? "actif" : ""}">${ic(icone)}<span>${esc(texte)}</span>${n ? `<i class="badge ${alerte ? "alerte" : ""}">${n}</i>` : ""}</a>`;
  const h = o(`data-vue="flotte"`, ["flotte", "tel"].includes(etat.vue), "grille", "Flotte")
    + o(`data-vue="traiter"`, ["traiter", "arrivee"].includes(etat.vue), "suivi", "Suivi", aTraiter)
    + (machinesSetup().length ? o(`data-vue="setup"`, etat.vue === "setup", "cle_molette", "Setup") : "")
    + o(`data-vue="tutoriels"`, etat.vue === "tutoriels", "livre", "Tutoriels")
    + o(`data-vue="parametres" data-onglet-vise="general"`, ["parametres", "assistant"].includes(etat.vue), "reglages", "Réglages");
  if (barre._html !== h) { barre.innerHTML = h; barre._html = h; }
}
// Plusieurs machines : la flotte d'une seule, en puces défilantes sous le titre (la barre de gauche n'est pas là)
function pucesMachines() {
  const ms = etat.flotte.filter((m) => m.ok || redemarrage(m) !== null);
  if (ms.length < 2) return "";
  const puce = (m, texte, n, actif) => `<a class="puce-flotte ${actif ? "actif" : ""}" data-vue="flotte" ${m ? `data-machine="${esc(m)}"` : ""}>${esc(texte)}${n !== undefined ? `<small>${n}</small>` : ""}</a>`;
  return `<div class="puces-flotte">${puce(null, "Toutes", telephones().length, !etat.machine)}${ms.map((m) => puce(m.machine, m.machine, m.ok ? (m.ferme.telephones || []).length : "…", etat.machine === m.machine)).join("")}</div>`;
}

// Téléphone : chercher un iPhone dans la flotte. Les cartes qui ne correspondent pas sont cachées, jamais retirées :
// leurs écrans en direct restent branchés et tout revient d'un coup. La barre elle-même n'est jamais redessinée
// pendant la frappe (le clavier se fermerait).
const simple = (x) => String(x ?? "").normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase();
const motsRecherche = () => (mobile() ? simple(etat.recherche).split(/\s+/).filter(Boolean) : []);
// Tous les mots, dans n'importe quel ordre : nom, serveur, modèle, iOS, état ; l'identifiant à partir de 4 caractères
function correspond(t, mots) {
  const m = t.mesures || {};
  const texte = simple([t.nom, t.machine, m.nom_iphone, modele(m.modele), m.ios && `ios ${m.ios}`, t.etat].filter(Boolean).join(" "));
  const id = simple(t.udid).replace(/-/g, "");
  return mots.every((x) => texte.includes(x) || (x.length >= 4 && id.includes(x.replace(/-/g, ""))));
}
const barreRecherche = () => `<div class="recherche-flotte"><div class="champ-recherche" role="search">${ic("loupe")}<input id="recherche-flotte" type="search" placeholder="Chercher un iPhone" aria-label="Chercher un iPhone" enterkeyhint="search" autocomplete="off" autocorrect="off" autocapitalize="none" spellcheck="false"><button type="button" data-effacer-recherche aria-label="Effacer la recherche">${ic("croix")}</button></div><p class="bilan-recherche" role="status" hidden></p></div>`;
function appliquerRecherche() {
  const page = document.getElementById("page"), barre = page.querySelector(".recherche-flotte");
  if (etat.vue !== "flotte" || !barre) { delete page.dataset.cherche; return; }
  const champ = barre.querySelector("input"), bilan = barre.querySelector(".bilan-recherche"), mots = motsRecherche();
  if (champ.value !== (etat.recherche || "") && document.activeElement !== champ) champ.value = etat.recherche || "";
  const cacher = (e, oui) => { if (e.hasAttribute("data-hors") !== oui) e.toggleAttribute("data-hors", oui); };
  if (!mots.length) {
    delete page.dataset.cherche;
    page.querySelectorAll("[data-hors]").forEach((e) => cacher(e, false));
    bilan.hidden = true;
    return;
  }
  page.dataset.cherche = "";
  const tels = telephones(etat.machine), trouves = new Set(tels.filter((t) => correspond(t, mots)).map((t) => t.machine + "/" + t.nom));
  let groupe = null;
  for (const e of page.children) {
    if (e === barre || e.matches(".entete, .puces-flotte")) continue;
    if (e.classList.contains("groupe")) { groupe = e; cacher(e, true); continue; }
    if (!e.classList.contains("grille")) { cacher(e, true); continue; }
    let n = 0;
    for (const c of e.querySelectorAll(".tel[data-tel]")) { const oui = trouves.has(cleCarte(c)); cacher(c, !oui); if (oui) n++; }
    cacher(e, !n);
    if (groupe) cacher(groupe, !n);
    groupe = null;
  }
  const n = trouves.size;
  // rien ici, mais ailleurs dans la flotte : proposé d'un geste
  const ailleurs = !n && etat.machine ? telephones().filter((t) => correspond(t, mots)).length : 0;
  const texte = n ? `${n} trouvé${n > 1 ? "s" : ""} sur ${tels.length}` : ailleurs ? `Rien sur ${esc(etat.machine)}. <button type="button" data-chercher-partout>Voir ${ailleurs} ailleurs</button>` : "Aucun iPhone trouvé";
  if (bilan._html !== texte) { bilan.innerHTML = texte; bilan._html = texte; }
  bilan.hidden = false;
}
function chercher(texte) {
  const avant = motsRecherche().length > 0;
  etat.recherche = texte;
  // les iPhones « en attente » masqués sont cherchés aussi : la flotte est refaite quand la recherche commence ou finit
  if (avant !== motsRecherche().length > 0 && pref("masquerAttente")) rendre();
  appliquerRecherche();
  // les résultats commencent juste sous la barre, même si on avait défilé
  const page = document.getElementById("page"), entete = page.querySelector(".entete");
  if (entete) page.scrollTop = Math.min(page.scrollTop, entete.offsetHeight);
}
document.addEventListener("input", (e) => { if (e.target.id === "recherche-flotte") chercher(e.target.value); });
document.addEventListener("keydown", (e) => {
  if (e.target.id !== "recherche-flotte" || e.isComposing) return;
  if (e.key === "Escape") { e.target.value = ""; chercher(""); e.target.blur(); }
  if (e.key !== "Enter") return;
  e.preventDefault(); e.target.blur();
  // « Rechercher » sur le clavier : un seul résultat s'ouvre, sinon le clavier se range
  const cartes = motsRecherche().length ? document.querySelectorAll("#page .grille:not([data-hors]) .tel[data-tel]:not([data-hors])") : [];
  if (cartes.length === 1) aller("tel", { machine: cartes[0].dataset.m, tel: cartes[0].dataset.tel });
});
document.addEventListener("click", (e) => {
  if (e.target.closest("[data-effacer-recherche]")) {
    const champ = document.getElementById("recherche-flotte");
    champ.value = ""; chercher(""); champ.focus();
  } else if (e.target.closest("[data-chercher-partout]")) aller("flotte");
});
ETROIT.addEventListener?.("change", () => appliquerRecherche());

// ---------------------------------------------------------------- ⌘K : ouvrir un iPhone au clavier
const SUR_MAC = /Mac|iPhone|iPad/.test(navigator.platform || "");
// Les derniers iPhones ouverts d'abord quand rien n'est tapé (⌘K puis Entrée : retour au précédent)
const recents = () => { try { const r = JSON.parse(localStorage.getItem("recents") || "[]"); return Array.isArray(r) ? r : []; } catch (_) { return []; } };
const noterRecent = (cle) => localStorage.setItem("recents", JSON.stringify([cle, ...recents().filter((x) => x !== cle)].slice(0, 12)));
function listePalette(texte) {
  const mots = simple(texte).split(/\s+/).filter(Boolean), q = mots.join(" ");
  const r = recents(), ici = etat.vue === "tel" ? etat.machine + "/" + etat.tel : "";
  // le nom qui commence par la saisie, puis un mot du nom, puis le nom qui la contient, puis le reste (modèle, serveur…)
  const rang = (t) => { const n = simple(t.nom); return n.startsWith(q) ? 0 : n.split(/[\s\-_.]+/).some((x) => x.startsWith(q)) ? 1 : n.includes(q) ? 2 : 3; };
  const ordre = (t) => { const c = t.machine + "/" + t.nom, i = r.indexOf(c); return c === ici ? 1000 : i < 0 ? 100 : i; };
  return telephones().filter((t) => correspond(t, mots)).map((t) => ({ t, r: q ? rang(t) : 0, o: ordre(t) }))
    .sort((a, b) => a.r - b.r || a.o - b.o || a.t.nom.localeCompare(b.t.nom, "fr", { numeric: true })).map((x) => x.t);
}
let palette = null; // { fond, choix, avant }
function fermerPalette() {
  if (!palette) return;
  const { fond, avant } = palette;
  palette = null;
  fond.remove();
  if (avant?.isConnected) avant.focus?.();
}
function peindrePalette() {
  const { fond } = palette, tels = (palette.tels = listePalette(fond.querySelector("input").value));
  palette.choix = Math.max(0, Math.min(palette.choix, tels.length - 1));
  const liste = fond.querySelector(".liste-palette");
  liste.innerHTML = tels.map((t, i) => `<a role="option" id="palette-${i}" data-i="${i}" aria-selected="${i === palette.choix}"><i class="pt ${ton(t)}"></i><b>${esc(t.nom)}</b><small>${esc([modele((t.mesures || {}).modele), t.machine].filter(Boolean).join(" · "))}</small></a>`).join("")
    || `<p class="vide-palette">${etat.lu ? "Aucun iPhone trouvé" : "Connexion aux machines…"}</p>`;
  choisirPalette(palette.choix);
}
function choisirPalette(i) {
  palette.choix = i;
  const champ = palette.fond.querySelector("input");
  palette.fond.querySelectorAll("[data-i]").forEach((a) => a.setAttribute("aria-selected", String(+a.dataset.i === i)));
  const a = palette.fond.querySelector(`[data-i="${i}"]`);
  if (a) { champ.setAttribute("aria-activedescendant", a.id); a.scrollIntoView({ block: "nearest" }); } else champ.removeAttribute("aria-activedescendant");
}
function ouvrirDePalette(i) {
  const t = palette?.tels[i];
  if (!t) return;
  palette.avant = null; // le clavier ira au nouvel iPhone
  fermerPalette();
  if (etat.vue !== "tel" || etat.machine !== t.machine || etat.tel !== t.nom) aller("tel", { machine: t.machine, tel: t.nom });
}
function ouvrirPalette() {
  if (palette) return fermerPalette();
  if (document.querySelector(".modale-fond, .modale-2fa")) return; // une question attend déjà une réponse
  fermerMenu();
  const fond = document.createElement("div");
  fond.className = "fond-palette";
  fond.innerHTML = `<div class="palette" role="dialog" aria-modal="true" aria-label="Ouvrir un iPhone"><div class="champ-palette">${ic("loupe")}<input type="text" placeholder="Ouvrir un iPhone" aria-label="Ouvrir un iPhone" role="combobox" aria-expanded="true" aria-controls="liste-palette" enterkeyhint="go" autocomplete="off" autocorrect="off" autocapitalize="none" spellcheck="false"></div><div class="liste-palette" id="liste-palette" role="listbox" aria-label="iPhones"></div></div>`;
  const actif = document.activeElement;
  palette = { fond, choix: 0, tels: [], avant: actif && actif !== document.body ? actif : null };
  document.body.appendChild(fond);
  const champ = fond.querySelector("input"), liste = fond.querySelector(".liste-palette");
  champ.addEventListener("input", () => { palette.choix = 0; peindrePalette(); liste.scrollTop = 0; });
  fond.addEventListener("keydown", (e) => {
    if (e.isComposing || !palette) return;
    const n = palette.tels.length, pas = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (pas) { e.preventDefault(); if (n) choisirPalette((palette.choix + pas + n) % n); }
    else if (e.key === "Enter") { e.preventDefault(); ouvrirDePalette(palette.choix); }
    else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); fermerPalette(); }
    else if (e.key === "Tab") e.preventDefault(); // le clavier reste dans la recherche
  });
  // la souris ne choisit que si elle bouge : la liste qui défile dessous ne change pas le choix du clavier
  liste.addEventListener("mousemove", (e) => { const a = e.target.closest("[data-i]"); if (a && +a.dataset.i !== palette?.choix) choisirPalette(+a.dataset.i); });
  fond.addEventListener("mousedown", (e) => { if (e.target === fond) { e.preventDefault(); fermerPalette(); } else if (e.target !== champ) e.preventDefault(); });
  fond.addEventListener("click", (e) => { const a = e.target.closest("[data-i]"); if (a) { e.stopPropagation(); ouvrirDePalette(+a.dataset.i); } });
  peindrePalette();
  champ.focus();
}
// ⌘K tapé dans l'écran d'un iPhone : sa page le dit à l'app, qui reprend d'abord le clavier
function paletteDepuisEcran(vue) {
  if (vue) invoke("clavier_app").catch(() => {}).then(() => palette?.fond.querySelector("input").focus());
  ouvrirPalette();
}
document.addEventListener("keydown", (e) => {
  if (!(SUR_MAC ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey) || e.shiftKey || e.altKey || e.key.toLowerCase() !== "k") return;
  e.preventDefault(); e.stopPropagation();
  if (!e.repeat) ouvrirPalette();
}, true);
document.addEventListener("click", (e) => { if (e.target.closest("[data-palette]")) ouvrirPalette(); });

// ---------------------------------------------------------------- flotte
function tuiles(tels) {
  const n = (f) => tels.filter(f).length;
  const temps = tels.map((t) => t.mesures && t.mesures.temperature).filter((x) => x != null);
  const batteries = tels.map((t) => t.mesures && t.mesures.batterie).filter((x) => x != null);
  const cpus = machinesOk().map((m) => m.ferme.machine && m.ferme.machine.pourcent).filter((x) => x != null);
  const enCours = n((t) => ["démarrage", "en file", "attend Apple"].includes(t.etat)) + arrivees().filter((a) => a.adoption && a.adoption.accord !== false).length;
  const tuile3 = temps.length ? `<div class="l">Temp. max</div><div class="v ${Math.max(...temps) >= 40 ? "bad" : ""}">${Math.round(Math.max(...temps))}°</div>` : "";
  const cpu = cpus.length ? Math.round(cpus.reduce((a, b) => a + b, 0) / cpus.length) : null;
  const rams = machinesOk().map((m) => m.ferme.machine).filter((x) => x && x.ram_total_go);
  const ram = rams.length ? (() => { const t = rams.reduce((a, x) => a + x.ram_total_go, 0), u = rams.reduce((a, x) => a + x.ram_utilisee_go, 0); return { t: Math.round(t * 10) / 10, u: Math.round(u * 10) / 10, p: Math.round((u / t) * 100) }; })() : null;
  const jauge = (p) => (p == null ? "" : `<i class="jauge ${p >= 85 ? "bad" : ""}"><i style="width:${Math.min(100, p)}%"></i></i>`);
  return `<div class="tuiles">
    <div class="tuile"><div class="l">Prêts</div><div class="v">${n((t) => t.etat === "prêt")}<small> / ${tels.length}</small></div></div>
    <div class="tuile"><div class="l">En cours</div><div class="v">${enCours}</div></div>
    ${tuile3 ? `<div class="tuile">${tuile3}</div>` : ""}
    <div class="tuile"><div class="l">CPU serveurs</div><div class="v ${cpu >= 85 ? "bad" : ""}">${cpu == null ? "—" : cpu + " %"}</div>${jauge(cpu)}</div>
    <div class="tuile"><div class="l">RAM serveurs</div><div class="v ${ram && ram.p >= 90 ? "bad" : ""}">${ram ? ram.p + " %" : "—"}${ram ? `<small> ${ram.u.toLocaleString("fr-FR")} / ${ram.t.toLocaleString("fr-FR")} Go</small>` : ""}</div>${jauge(ram && ram.p)}</div></div>`;
}

function bandeaux(machine, tout = false) {
  let h = "";
  for (const m of etat.flotte) {
    if (!m.ok && !m.attente && m.hote && !s_eteint(m) && redemarrage(m) === null && (!machine || m.machine === machine)) h += `<div class="bandeau bad">${ic("alerte")}<span>${esc(m.machine)} : ${esc(m.erreur)}</span></div>`;
    // sans image développeur sur la machine, aucun iPhone ne démarre (ni vidéo CoreDevice, ni doigt, ni WDA)
    if (m.ok && m.ferme?.image_dev === false && (!machine || m.machine === machine))
      h += `<div class="bandeau bad">${ic("alerte")}<span>${esc(m.machine)} : image développeur absente, ses iPhones ne peuvent pas démarrer. ${m.hote ? "Copie Image.dmg, Image.trustcache et BuildManifest.plist dans ~/.local/share/scx/ddi sur ce serveur" : "Mets à jour l'app ios-scrcpy : elle la pose toute seule"}.</span></div>`;
  }
  // Refus d'Apple : une seule ligne courte par raison (le détail reste dans « Voir » et au survol)
  const refus = {};
  for (const a of arrivees()) {
    if ((machine && a.machine !== machine) || a.adoption || a.installation || !a.apple?.erreur) continue;
    const brut = String(a.apple.texte || "").replace(/^signature impossible : /, "");
    const raison = brut.split(/: (?=[a-z])/)[0].slice(0, 90);
    (refus[raison] ||= []).push({ a, brut });
  }
  for (const [raison, l] of Object.entries(refus)) {
    const noms = l.map((x) => x.a.nom).join(", ");
    h += `<div class="bandeau bad" title="${esc(l.map((x) => x.a.nom + " : " + x.brut).join("\n"))}">${ic("alerte")}<span>${l.length > 1 ? `${l.length} iPhones pas signés` : `${esc(noms)} pas signé`} : ${esc(raison)}${l.length > 1 ? ` <span class="muet">(${esc(noms)})</span>` : ""}</span><a class="voir" data-arrivee="${esc(l[0].a.cle)}">Voir</a></div>`;
  }
  for (const a of arrivees()) {
    if (machine && a.machine !== machine) continue;
    if (!a.adoption && !a.installation && a.apple?.erreur) continue;
    let texte, cls;
    if (a.adoption?.accord === false) {
      // adoption au clic (Mac personnel) : rien ne se fait sur cet iPhone sans l'accord de la personne
      h += `<div class="bandeau warn">${ic("tel")}<span>Nouvel iPhone branché sur ${esc(a.machine)} : l'ajouter à la ferme ? Rien ne se fait dessus sans ton accord.</span>
        <button class="btn petit" data-arrivee-non="${esc(a.cle)}">Ignorer</button><button class="btn petit bleu" data-arrivee-oui="${esc(a.cle)}">Ajouter à la ferme</button></div>`;
      continue;
    }
    if (a.adoption) {
      cls = demandeGeste(a) ? "warn" : "info";
      const t = a.adoption.texte || "";
      texte = /Se fier/.test(t) && !/touché/.test(t) ? `Nouvel iPhone sur ${a.machine} : touche « Se fier » sur son écran`
        : /mode développeur/.test(t) && !/activé/.test(t) ? `Nouvel iPhone sur ${a.machine} : active le mode développeur dans Réglages`
        : `Nouvel iPhone sur ${a.machine} : préparation en cours`;
    } else if (a.installation) {
      cls = "info"; texte = `${a.nom} sur ${a.machine} : installation de WDA`;
    } else if (a.apple.erreur) {
      cls = "bad"; texte = `${a.nom} : ${a.apple.texte}`;
    } else {
      cls = "info";
      texte = a.apple.etape === "signature" ? `${a.nom} : signature de WDA en cours`
        : `${a.nom} sur ${a.machine} : Apple le traite${a.apple.inscrit ? " depuis " + depuis(a.apple.inscrit) : ""}, rien à faire`;
    }
    // Ce qui suit son cours seul (préparation, Apple, signature) ne prend pas une ligne : une pastille en haut à droite.
    // (sauf sur Suivi, qui liste tous les iPhones en route : sinon son compteur disait 1 sur une page vide)
    if (cls === "info" && !tout) continue;
    h += `<div class="bandeau ${cls}">${ic(cls === "warn" ? "tel" : cls === "info" ? "sablier" : "alerte")}<span>${esc(texte)}</span><a class="voir" data-arrivee="${esc(a.cle)}">Voir</a></div>`;
  }
  return h;
}
function notifications(machine) {
  const effacees = JSON.parse(localStorage.getItem("notifsEffacees") || "[]");
  const etapeArrivee = (a) => a.apple?.erreur ? "Apple a refusé : à reprendre" : a.installation ? "installation de WDA" : a.adoption ? "préparation en cours" : a.apple?.etape === "signature" ? "signature de WDA" : "Apple le traite (rien à faire)";
  const liste = [
    ...arrivees().filter((a) => !machine || a.machine === machine).map((a) => ({ id: `a:${a.cle}:${etapeArrivee(a)}`, type: "arrivee", cle: a.cle, icone: "sablier", cls: "info", titre: a.nom || "Nouvel iPhone", sous: etapeArrivee(a) })),
    // branché mais il se vide : avant 0 %, où il faudrait retaper le code sur l'iPhone
    ...telephones(machine).filter((t) => t.mesures?.decharge && t.etat !== "débranché").map((t) => ({ id: `d:${t.machine}/${t.nom}:${new Date().toDateString()}`, type: "tel", m: t.machine, nom: t.nom, icone: "alerte", cls: "warn",
      titre: t.nom, sous: `Se décharge alors qu'il est branché : ${t.mesures.batterie ?? "?"} %, −${t.mesures.decharge.perte} % en ${t.mesures.decharge.minutes} min` })),
    ...telephones(machine).filter((t) => ton(t) === "bad").map((t) => ({ id: `p:${t.machine}/${t.nom}:${t.etat}:${t.message || ""}`, type: "tel", m: t.machine, nom: t.nom, icone: "alerte", cls: "bad", titre: t.nom, sous: t.message || libelle(t) })),
  ];
  return liste.filter((n) => !effacees.includes(n.id) && !(pref("sansNotifInfo") && n.cls === "info"));
}
function effacerNotifs(ids) {

  const effacees = JSON.parse(localStorage.getItem("notifsEffacees") || "[]").concat(ids);
  // ne garder que les 200 dernières (les anciennes ne reviendront plus)
  localStorage.setItem("notifsEffacees", JSON.stringify(effacees.slice(-200)));
}
function pastilleEnCours(machine) {
  const n = notifications(machine).length;
  return `<button class="cloche ${etat.clocheOuverte ? "ouverte" : ""}" data-cloche title="Notifications" aria-label="Notifications">${ic("cloche")}${n ? `<span class="badge">${n}</span>` : ""}</button>`;
}
function ouvrirCloche(bouton, anime = true) {
  fermerMenu();
  const liste = notifications(etat.machine);
  let h = `<div class="menu-ctx notifs" role="menu"><div class="tete ligne-tete">Notifications${liste.length ? `<a data-notif-tout>Tout effacer</a>` : ""}</div>`;
  for (const n of liste) h += `<div class="notif"><button ${n.type === "arrivee" ? `data-notif-arrivee="${esc(n.cle)}"` : `data-notif-tel="${esc(n.nom)}" data-m="${esc(n.m)}"`}><span class="pt-i ${n.cls}">${ic(n.icone)}</span><span><b>${esc(n.titre)}</b><small>${esc(n.sous)}</small></span></button><button class="effacer" data-notif-effacer="${esc(n.id)}" title="Effacer" aria-label="Effacer">${ic("croix")}</button></div>`;
  if (!liste.length) h += `<div class="vide-menu">Rien de nouveau.</div>`;
  document.body.insertAdjacentHTML("beforeend", h + `</div>`);
  if (!anime) document.querySelector(".notifs:not(.sortie)").style.animation = "none";
  const menu = document.querySelector(".menu-ctx:not(.sortie)"), r = bouton.getBoundingClientRect();
  if (mobile()) return placerMenu(menu, 0, 0); // téléphone : en feuille, comme les autres menus
  menu.style.left = Math.max(8, r.right - menu.offsetWidth) + "px";
  menu.style.top = r.bottom + 6 + "px";
}

function carteTel(t) {
  const cle = t.machine + "/" + t.nom;
  const v = etat.vignettes[cle];
  const pret = t.etat === "prêt";
  // Éteint : d'après la capture de WDA (juste), pas d'après la mesure du direct (se trompait sur un écran figé)
  const direct = pret && etat.directCartes && etat.directs[cle] ? etat.directs[cle] + "&apercu" + paramCamera(t) : "";
  // Le direct noir dit aussi « éteint » : la capture de WDA peut rendre l'ancienne image (couleurs) écran éteint
  const eteint = !!((v && v.sombre) || (direct && etat.sombreDirect[cle] === true)) && !(Date.now() - (etat.allumeA[cle] || 0) < 8000);
  // affichage permanent (14 Pro et après) : rien par-dessus, l'image de l'iPhone se dessine telle quelle
  const permanent = eteint && aAffichagePermanent((t.mesures || {}).modele);
  const voileEteint = permanent ? "" : `<span class="eteint">${ic("cadenas")}<b>Écran éteint</b><small>${esc(details(t))}</small></span>`;
  const ecran = direct
    // Jamais un écran noir sans rien : la dernière capture reste dessous tant que le direct n'a pas montré sa
    // première image ; sans capture, « Connexion à l'écran… »
    ? `${v && !eteint ? `<img class="fond" src="${v.src}" alt="" draggable="false">` : ""}<iframe src="${esc(direct)}" data-url="${esc(direct)}" tabindex="-1"></iframe>${eteint ? voileEteint : !v ? `<span class="attente-carte"><span class="rond-attente"></span><small>Connexion à l'écran…</small></span>` : ""}`
    : v && pret
    ? `<img src="${v.src}" alt="" draggable="false">${v.sombre ? voileEteint : ""}`
    : ["démarrage", "en file"].includes(t.etat)
    ? `<span class="vide-ecran demarre ${ton(t)}">${ic(t.etat === "en file" ? "sablier" : "relance", t.etat === "démarrage" ? "tourne" : "")}<b>${t.etat === "en file" ? "En file" : "Démarrage"}${t.etape ? ` · ${t.etape}/4` : ""}</b>
        <small>${esc(t.etat === "en file" ? "un iPhone démarre à la fois" : t.message || "lance la session")}</small>
        ${t.etat === "démarrage" ? `<i class="barre-dem"><i style="width:${Math.max(6, (t.etape || 0) * 25 - 10)}%"></i></i>` : ""}</span>`
    : pret
    // prêt, mais pas encore de capture : on la charge (pas un sablier qui fait croire à une attente de la ferme)
    ? `<span class="attente-carte"><span class="rond-attente"></span><small>Connexion à l'écran…</small></span>`
    : `<span class="vide-ecran ${ton(t)}">${ic(pret ? "sablier" : t.etat === "débranché" ? (t.wifi ? "wifi" : "prise") : ton(t) === "bad" ? "alerte" : ton(t) === "warn" ? "sablier" : "tel")}<small>${esc(details(t))}</small></span>`;
  const b = (action, icone, titre, nom = "") =>
    `<button class="btn" title="${titre}" data-carte="${action}" data-nom="${nom}" data-m="${esc(t.machine)}" data-t="${esc(t.nom)}" ${pret && !etat.occupe[cle + action] ? "" : "disabled"}>${etat.occupe[cle + action] ? ic("relance", "tourne") : ic(icone)}</button>`;
  return `<div class="tel ${ton(t)}" data-tel="${esc(t.nom)}" data-m="${esc(t.machine)}" title="${esc(t.message || "")}">
    <div class="nom"><i class="pt ${ton(t)}"></i><span>${esc(t.nom)}</span>${!etat.machine && !grouper() ? `<small class="machine-carte">${esc(t.machine)}</small>` : ""}</div>
    <div class="ecran vitre ${aBoutonHome((t.mesures || {}).modele) ? "a-home" : ""}">${ecran}${htmlCamera(t)}</div>
    <div class="mini-boutons">${b("bouton", "apps", "Apps ouvertes", "apps")}${b("bouton", "maison", "Accueil", "accueil")}${!eteint && (v || etat.sombre[cle] === false) ? b("verrouiller", "cadenas", "Verrouiller") : b("deverrouiller", "ouvert", "Déverrouiller")}</div></div>`;
}

const enAttente = (t) => ["attend Apple", "en file", "démarrage", "débranché", "arrêt"].includes(t.etat);
// Une ferme injoignable qui redémarre : relancée depuis l'app, joignable il y a peu, ou ferme de ce Mac activée
const s_eteint = (m) => !m.ok && (m.eteinte || Date.now() - (etat.extinctions[m.machine] || 0) < 300000);
function redemarrage(m) {
  if (m.ok || m.attente) return null;
  if (Date.now() - (etat.extinctions[m.machine] || 0) < 300000 && !etat.allumages[m.machine]) return null;
  // éteinte : « redémarre » seulement si l'app vient de la redémarrer ou de l'allumer (4 min au plus)
  if (m.eteinte) {
    const d = etat.redemarrages[m.machine];
    return d && Date.now() - d < 240000 ? Math.round((Date.now() - d) / 1000) : null;
  }
  let debut = etat.redemarrages[m.machine] || (Date.now() - (etat.vuOk[m.machine] || 0) < 180000 ? etat.vuOk[m.machine] : null);
  if (!debut && !m.hote && etat.fermeLocale?.active) debut = etat.fermeLocale.depuis ||= Date.now();
  return debut ? Math.max(0, Math.round((Date.now() - debut) / 1000)) : null;
}
function blocRedemarrage(m, s) {
  const allume = etat.allumages[m.machine] && Date.now() - etat.allumages[m.machine] < 240000;
  return `<div class="panneau redemarre"><div class="anneau"></div><div><b>${allume ? `${esc(m.machine)} s'allume` : m.hote ? `La ferme de ${esc(m.machine)} redémarre` : "La ferme de ce Mac démarre"}</b>
    <p>${allume ? "Elle démarre (30 s à 1 min), puis sa ferme et chaque iPhone repartent." : "Elle revient dans quelques secondes, puis chaque iPhone repart à son tour."}${s ? ` <span class="muet">${s} s</span>` : ""}</p></div></div>`;
}
// Machine éteinte : un bouton pour l'allumer (Wake-on-LAN), ou comment le rendre possible
function blocEteinte(m) {
  const occ = etat.occupe["allumer:" + m.machine];
  m = { ...m, allumable: m.allumable || m.reveil };
  return `<div class="panneau eteinte"><div class="rond-off">${ic("power")}</div><div class="txt"><b>${esc(m.machine)} est éteinte</b>
    <p>${m.allumable ? "Ses iPhones reviendront avec elle." : "Pour l'allumer d'ici, active l'allumage à distance la prochaine fois qu'elle est allumée."}</p></div>
    ${m.allumable && !WEB ? `<button class="btn bleu" data-allumer="${esc(m.machine)}" ${occ ? "disabled" : ""}>${occ ? ic("relance", "tourne") : ic("power")}Allumer</button>` : ""}</div>`;
}
const grouper = () => pref("grouperMachines");
function pageFlotte() {
  const machine = etat.machine;
  const tels = telephones(machine);
  const prets = tels.filter((t) => t.etat === "prêt");
  let h = `<div class="entete" data-tauri-drag-region><div data-tauri-drag-region><h1 data-tauri-drag-region>${esc(machine || "Toute la flotte")}</h1></div><div class="actions-flotte">
    <div class="groupe-affichage"><button class="interrupteur ${etat.directCartes ? "on" : ""}" data-direct-cartes role="switch" aria-checked="${etat.directCartes}" title="L'écran en direct sur chaque carte (ne déverrouille rien)"><i></i>Direct</button><span class="sep"></span>${segmentsFlotte(tels)}${!machine && etat.flotte.filter((m) => m.ok).length > 1 ? `<span class="sep"></span><button class="tri-machines ${grouper() ? "on" : ""}" data-grouper title="${grouper() ? "Mélanger les machines (trié par nom)" : "Ranger par machine"}">${ic("serveur")}Par machine</button>` : ""}</div>
    <div class="duo-verrou"><button class="btn bleu" data-tout-deverrouiller ${prets.length ? "" : "disabled"}>${etat.occupe.tous ? ic("relance", "tourne") : ic("ouvert")}Tout déverrouiller</button><button class="btn bleu carre" data-tout-verrouiller title="Tout verrouiller" aria-label="Tout verrouiller" ${prets.length ? "" : "disabled"}>${etat.occupe.tousV ? ic("relance", "tourne") : ic("cadenas")}</button></div>${pastilleEnCours(machine)}</div></div>`;
  if (etat.lu) h += barreRecherche();
  h += pucesMachines();
  h += bandeaux(machine);
  if (!etat.lu) return h + `<div class="vide">Connexion aux machines…</div>`;
  // les machines pas encore lues : dites, sans retenir les autres
  const attendues = etat.flotte.filter((m) => m.attente && (m.hote || etat.fermeLocale?.active) && (!machine || m.machine === machine)).map((m) => m.machine);
  if (attendues.length) h += `<div class="vide">Connexion à ${esc(attendues.join(", "))}…</div>`;
  // fermes en redémarrage : un bloc animé au lieu d'un vide
  for (const m of etat.flotte) {
    if (m.ok || (machine && m.machine !== machine)) continue;
    const s = redemarrage(m);
    if (s !== null) h += `<div class="groupe"><b>${esc(m.machine)}</b> · ${etat.allumages[m.machine] ? "allumage" : "redémarrage"}</div>` + blocRedemarrage(m, s);
    else if (s_eteint(m)) h += `<div class="groupe"><b>${esc(m.machine)}</b> · éteinte</div>` + blocEteinte(m);
  }
  // toute la flotte sans tri par machine : une seule grille, la machine écrite sur chaque carte
  if (!machine && !grouper()) {
    const tous = [...tels].sort((a, b) => a.nom.localeCompare(b.nom, "fr", { numeric: true }));
    const masquer = pref("masquerAttente") && !motsRecherche().length, caches = tous.filter(enAttente);
    const liste = masquer ? tous.filter((t) => !enAttente(t)) : tous;
    h += `<div class="groupe"><b>Tous les iPhones</b><span class="total"> · ${tous.length}</span>${caches.length ? `<button class="oeil-attente ${masquer ? "actif" : ""}" data-masquer-attente title="${masquer ? "Montrer" : "Masquer"} les iPhones en attente">${ic(masquer ? "oeil" : "oeil_ouvert")}${masquer ? `${caches.length} en attente masqué${caches.length > 1 ? "s" : ""}` : "Masquer l'attente"}</button>` : ""}</div>`;
    if (liste.length) h += `<div class="grille" data-grille="*">${liste.map(carteTel).join("")}</div>`;
    return h;
  }
  for (const m of machinesOk()) {
    if (machine && m.machine !== machine) continue;
    const tous = tels.filter((t) => t.machine === m.machine);
    if (!tous.length && !machine) continue;
    // l'œil masque les iPhones en attente (Apple, file, démarrage, débranchés) ; les pannes restent visibles
    const caches = tous.filter(enAttente), masquer = pref("masquerAttente") && !motsRecherche().length;
    const liste = masquer ? tous.filter((t) => !enAttente(t)) : tous;
    h += `<div class="groupe"><b>${esc(m.machine)}</b><span class="total"> · ${tous.length} iPhone${tous.length > 1 ? "s" : ""}</span>${caches.length ? `<button class="oeil-attente ${masquer ? "actif" : ""}" data-masquer-attente title="${masquer ? "Montrer" : "Masquer"} les iPhones en attente">${ic(masquer ? "oeil" : "oeil_ouvert")}${masquer ? `${caches.length} en attente masqué${caches.length > 1 ? "s" : ""}` : "Masquer l'attente"}</button>` : ""}</div>`;
    h += liste.length ? `<div class="grille" data-grille="${esc(m.machine)}">${liste.map(carteTel).join("")}</div>` : `<div class="vide">Aucun iPhone sur cette machine : branches-en un, il entrera seul dans la ferme.</div>`;
  }
  if (!machinesOk().length && !etat.flotte.some((m) => m.attente || redemarrage(m) !== null || s_eteint(m))) h += `<div class="panneau"><div class="vide">Aucune machine joignable. Ajoute un serveur, ou suis la mise en route.</div></div>`;
  return h;
}

// ---------------------------------------------------------------- paramètres (préférences de cette app)
const PREFS = {
  directCartes: { titre: "Écrans en direct sur les cartes", texte: "Chaque carte de la flotte montre l'écran en direct (sans déverrouiller l'iPhone). Éteint : une vignette toutes les quelques secondes.", defaut: true },
  animations: { titre: "Animations", texte: "Ouverture des iPhones, changement de page, menu de gauche.", defaut: true },
  masquerIP: { titre: "Masquer les adresses des serveurs", texte: "Les adresses (utilisateur@IP) sont remplacées par des points : pratique pour une capture d'écran ou une démo.", defaut: false },
  fondPixels: { titre: "Fond animé", texte: "Une grille de points discrète qui s'allume autour de la souris.", defaut: true },
  grouperMachines: { titre: "Flotte rangée par machine", texte: "Toute la flotte en un bloc par serveur. Éteint : une seule grille triée par nom, la machine écrite à côté de chaque iPhone.", defaut: true },
  masquerAttente: { titre: "Masquer les iPhones en attente", texte: "Sur la flotte, les iPhones qui attendent Apple, leur tour ou qui démarrent ne prennent plus de place (l'œil à côté du nom du serveur).", defaut: false },
  sansNotifInfo: { titre: "Cloche : seulement les problèmes", texte: "Les iPhones en préparation ne s'affichent plus dans la cloche, seulement ceux qui ont besoin de toi.", defaut: false },
};
function pref(nom) {
  const v = localStorage.getItem("pref:" + nom);
  return v === null ? PREFS[nom].defaut : v === "oui";
}
// Onglet Image : mode par défaut et réglages du flux de chaque machine (options d'ios-scrcpy de la ferme)
const CHAMPS_VIDEO = [
  // [libellé, aide, unité, [clé en direct, défaut], [clé cartes, défaut] ou null]
  ["Images par seconde", "", "img/s", ["ips", "60"], ["ips_cache", "2"]],
  ["Taille de l'image", "en % de l'écran", "%", ["echelle", "75"], ["echelle_cache", "75"]],
  ["Débit", "H.264 seulement", "Mbit/s", ["debit", "6"], ["debit_cache", "6"]],
  ["Qualité JPEG", "sans H.264", "/100", ["qualite", "60"], null],
];
function ongletImage() {
  let h = "";
  for (const m of machinesOk()) {
    const d = m.ferme.video_defaut || "wda", r = m.ferme.reglages_video || {};
    const champ = ([k, def], unite) => `<div class="num"><input name="${k}" type="text" inputmode="decimal" placeholder="${def}" value="${r[k] ?? ""}" autocomplete="off"><em>${unite}</em></div>`;
    h += `<form class="panneau prefs reglages-video" data-m="${esc(m.machine)}">
      ${machinesOk().length > 1 ? `<div class="t">${ic("serveur")}${esc(m.machine)}</div>` : ""}
      <div class="pref"><div><b>Image par défaut</b><p>Pour les nouveaux iPhones et ceux sans choix propre, à leur prochain démarrage.</p></div>
        <button type="button" class="liste" data-deroulant="defaut" data-m="${esc(m.machine)}">${ic("m_" + d)}<span>${MODES_VIDEO.find((x) => x[0] === d)[1]}</span>${ic("chevron")}</button></div>
      <div class="pref"><div><b>H.264 encodé par l'iPhone</b><p>Mode WDA : plus fluide et plus léger que le MJPEG.</p></div>
        <button type="button" class="interrupteur ${r.h264 ? "on" : ""}" data-h264 role="switch" aria-checked="${!!r.h264}"><i></i></button></div>
      <div class="table-flux">
        <div class="tete-flux"><span></span><span>Quand tu regardes</span><span>Cartes et vignettes</span></div>
        ${CHAMPS_VIDEO.map(([l, aide, unite, direct, cache]) => `<div class="ligne-flux"><div><b>${l}</b>${aide ? `<small>${aide}</small>` : ""}</div>${champ(direct, unite)}${cache ? champ(cache, unite) : `<div class="num vide-num">—</div>`}</div>`).join("")}
        <p class="aide-flux">Un champ vide garde la valeur par défaut, en gris.</p>
      </div>
      <div class="actions-reglages"><button type="submit" class="btn" data-appliquer="non">Enregistrer</button><button type="submit" class="btn bleu" data-appliquer="oui">${ic("relance")}Enregistrer et relancer</button></div></form>`;
  }
  return h || `<div class="vide">Aucun serveur joignable.</div>`;
}
const DELAIS_REPOS = [[30], [60], [120], [300], [600], [1800], [0]];
// Relance USB d'un iPhone qui se vide alors qu'il est branché : sous ce seuil (0 : coupée)
const SEUILS_DECHARGE = [0, 15, 20, 30, 40, 50];
const texteDecharge = (r) => r && r.active ? `Sous ${r.seuil} %` : "Coupée";
const prefDecharge = (m) => `<div class="pref"><div><b>Relancer l'USB d'un iPhone qui se vide</b><p>Quand un iPhone branché perd plus de batterie qu'il n'en gagne et passe sous ce seuil, sa prise USB est relancée pour reprendre la charge (à 0 %, il faudrait retaper le code sur l'iPhone).</p></div>
      <button class="liste" data-deroulant="decharge" data-m="${esc(m.machine)}">${ic("relance")}<span>${texteDecharge(m.ferme.relance_decharge)}</span>${ic("chevron")}</button></div>`;
const dureeRepos = (s) => (+s === 0 ? "Jamais" : s < 60 ? `${s} s` : `${Math.round(s / 60)} min`);
function pageParametres() {
  // version web : une seule ferme, sans SSH ni trousseau du Mac (serveurs, compte Apple et codes : app du Mac)
  let onglet = etat.onglet || "general";
  if (WEB && !["general", "image"].includes(onglet)) onglet = etat.onglet = "general";
  const onglets = WEB ? [["general", "Général"], ["image", "Image"]] : [["general", "Général"], ["image", "Image"], ["serveurs", "Serveurs"], ["forfaits", "Forfaits"], ["apple", "Compte Apple"], ["codes", "Codes"]];
  // clic droit sur une machine › « Réglages de la machine… » : un onglet de plus, rien que pour elle
  const seule = etat.reglagesMachine && machinesOk().find((m) => m.machine === etat.reglagesMachine);
  if (seule) onglets.push(["machine", seule.machine]);
  else if (onglet === "machine") etat.onglet = "general";
  let h = `<div class="entete" data-tauri-drag-region><div data-tauri-drag-region><h1 data-tauri-drag-region>Paramètres</h1></div></div>
    <div class="onglets">${onglets.map(([k, l]) => `<button data-onglet="${k}" class="${k === onglet ? "actif" : ""}">${l}</button>`).join("")}</div><div class="contenu-onglet">`;
  const sansTete = (html) => html.replace(/^<div class="entete" data-tauri-drag-region><div data-tauri-drag-region><h1 data-tauri-drag-region>[^<]*<\/h1>(<p class="sous">[^<]*<\/p>)?<\/div><\/div>/, (_, sous) => sous ? `<p class="sous intro">${sous.replace(/<\/?p[^>]*>/g, "")}</p>` : "");
  if (onglet === "apple") return h + sansTete(pageApple()) + `</div>`;
  if (onglet === "codes") return h + sansTete(pageCodes()) + `</div>`;
  if (onglet === "forfaits") return h + ongletForfaits() + `</div>`;
  if (onglet === "serveurs") return h + sansTete(pageServeurs()) + `</div>`;
  if (onglet === "image") return h + ongletImage() + `</div>`;
  if (onglet === "machine" && seule) return h + `<p class="sous intro">Réglages propres à ${esc(seule.machine)}. Les mêmes, pour toutes les machines, sont dans Général.</p>` + panneauNouveaux(seule.machine) + `</div>`;
  const langue = localStorage.getItem("pref:langue") || "auto";
  h += `<div class="panneau prefs"><div class="pref"><div><b>${ic("globe")} Langue · Language</b><p>Auto suit la langue du système.</p></div>
    <div class="bascule-apple bascule-langue">${[["auto", "Auto"], ["fr", "Français"], ["en", "English"]].map(([k, l]) =>
      `<button data-langue="${k}" class="${k === langue ? "actif" : ""}" data-brut>${l}</button>`).join("")}</div></div></div>`;
  // version web : le site du Mac a son panneau Sécurité (rempli par web.js) ; le site d'un serveur, la déconnexion
  if (WEB && window.scxWeb.mac) h += `<div class="panneau prefs" id="securite-web"></div>`;
  else if (WEB) h += `<div class="panneau prefs"><div class="pref"><div><b>Connexion</b><p>Ferme ${esc(window.scxWeb.machine)}. Se déconnecter oublie le code d'accès dans ce navigateur.</p></div>
    <button class="btn" data-deconnecter>Se déconnecter</button></div></div>`;
  h += panneauNouveaux();
  h += panneauRaccourci();
  h += panneauWifi();
  h += `<div class="panneau prefs">`;
  for (const [nom, p] of Object.entries(PREFS)) {
    const on = nom === "directCartes" ? etat.directCartes : pref(nom);
    h += `<div class="pref"><div><b>${esc(p.titre)}</b><p>${esc(p.texte)}</p></div><button class="interrupteur ${on ? "on" : ""}" data-pref="${nom}" role="switch" aria-checked="${on}"><i></i></button></div>`;
  }
  h += `</div><div class="panneau prefs">`;
  for (const m of machinesOk()) {
    const s = m.ferme.repos_s ?? 60;
    h += `<div class="pref"><div><b>Verrouillage sans activité${machinesOk().length > 1 ? ` · ${esc(m.machine)}` : ""}</b><p>Un iPhone que personne ne regarde ni ne touche se reverrouille après ce délai.</p></div>
      <button class="liste" data-deroulant="repos" data-m="${esc(m.machine)}">${ic("horloge")}<span>${dureeRepos(s)}</span>${ic("chevron")}</button></div>`;
    if (m.ferme.relance_decharge) h += prefDecharge(m).replace("</b>", machinesOk().length > 1 ? ` · ${esc(m.machine)}</b>` : "</b>");
  }
  h += `</div><div class="panneau prefs" hidden>`;
  for (const m of []) {
    const d = m.ferme.video_defaut || "wda", qt = m.ferme.quicktime === false || m.ferme.systeme === "linux";
    h += `<div class="pref"><div><b>Image par défaut${machinesOk().length > 1 ? ` · ${esc(m.machine)}` : ""}</b><p>Pour les nouveaux iPhones et ceux sans choix propre (à leur prochain démarrage). Chaque iPhone peut garder le sien dans sa fiche.</p></div>
      <button class="liste" data-deroulant="defaut" data-m="${esc(m.machine)}">${ic("m_" + d)}<span>${MODES_VIDEO.find((x) => x[0] === d)[1]}</span>${ic("chevron")}</button></div>`;
  }
  h += `</div><div class="panneau prefs">
    <div class="pref"><div><b>Vider le cache</b><p>Vignettes et clichés d'écran gardés par l'app : ils sont relus aussitôt. Rien n'est effacé sur les serveurs.</p></div><button class="btn" data-vider-cache>${ic("balai")}Vider</button></div>
    <div class="pref"><div><b>Notifications effacées</b><p>Fait revenir dans la cloche les notifications que tu as effacées.</p></div><button class="btn" data-notifs-revenir>${ic("cloche")}Rétablir</button></div>
    <div class="pref"><div><b>Préférences par défaut</b><p>Remet les interrupteurs ci-dessus et la largeur du menu de gauche comme au premier lancement.</p></div><button class="btn" data-prefs-defaut>${ic("relance")}Réinitialiser</button></div>
  `;
  h += `</div>${panneauDiag()}<div class="panneau prefs">${prefVersion()}</div></div>`;
  return h;
}
function pageTraiter() {
  const pannes = telephones().filter((t) => ton(t) === "bad");
  let h = `<div class="entete" data-tauri-drag-region><div data-tauri-drag-region><h1 data-tauri-drag-region>Suivi</h1><p class="sous">Les nouveaux iPhones en route, et ceux qui ont besoin de toi</p></div></div>`;
  h += `<h2>Nouveaux iPhones</h2>` + (bandeaux(null, true) || `<div class="bandeau ok">${ic("coche")}<span>Aucun nouvel iPhone en route.</span></div>`);
  h += `<h2>En panne</h2>`;
  h += pannes.length ? `<div class="grille">${pannes.map(carteTel).join("")}</div>` : `<div class="panneau"><div class="vide">Rien en panne.</div></div>`;
  return h;
}

// ---------------------------------------------------------------- setup
// Réglages, mise à jour d'iOS, apps et écran d'accueil : joués par la ferme, un iPhone à la fois, suivis ici en direct.
const SU = etat.setup = {
  machine: localStorage.getItem("setupMachine") || "", lu: {}, erreur: "", tels: new Set(), ouverts: new Set(), images: {}, occupe: "",
  choix: { maj: false, reglages: true, apps: true, ecran: true, refaire: false, ...JSON.parse(localStorage.getItem("setupChoix") || "{}") },
  resultats: null, terme: "",
};
const machinesSetup = () => machinesOk().filter((m) => m.ferme.setup?.disponible);
const machineSetup = () => machinesSetup().find((m) => m.machine === SU.machine) || machinesSetup().find((m) => m.ferme.setup.en_cours)
  || [...machinesSetup()].sort((a, b) => (b.ferme.telephones || []).length - (a.ferme.telephones || []).length)[0];
const FAIT_SETUP = ["fini", "echec", "arrete"];
const avanceSetup = (s) => { const total = s.tels.reduce((n, t) => n + t.total, 0) || 1; return Math.round(100 * s.tels.reduce((n, t) => n + (FAIT_SETUP.includes(t.etat) ? t.total : t.faits + t.echecs), 0) / total); };
const pluriel = (n, mot) => `${n} ${mot}${n > 1 ? "s" : ""}`;

async function lireSetup() {
  const m = machineSetup();
  if (!m || lireSetup.enCours) return;
  lireSetup.enCours = true;
  try { SU.lu[m.machine] = { ...(await invoke("setup", { machine: m.machine, action: "lire", corps: null })), recu: Date.now() / 1000 }; SU.erreur = ""; }
  catch (e) { SU.erreur = String(e); }
  lireSetup.enCours = false;
  if (etat.vue === "setup") rendre();
}
async function agirSetup(action, corps = {}) {
  const m = machineSetup();
  if (!m) return null;
  try {
    const r = await invoke("setup", { machine: m.machine, action, corps });
    if (r?.modele && SU.lu[m.machine]) SU.lu[m.machine].modele = r.modele;
    return r || {};
  } catch (e) { toast(String(e), 7000); lireSetup(); return null; }
}
// Un changement du modèle : montré tout de suite, puis rangé sur la ferme
async function changerModele(f) {
  const s = SU.lu[machineSetup()?.machine];
  if (!s) return;
  const modele = structuredClone(s.modele);
  f(modele); s.modele = modele; rendre();
  await agirSetup("modele", { modele }); rendre();
}

const ICONE_ETAPE = { attend: `<span class="pt-dem"></span>`, en_cours: ic("relance", "tourne"), a_toi: ic("alerte"), fait: ic("coche"), deja: ic("coche"), saute: `<span class="tiret">–</span>`, echec: ic("croix") };
const ETAT_SETUP = { attend: ["neutre", "En attente"], en_cours: ["info", "En cours"], a_toi: ["warn", "À toi"], fini: ["ok", "Terminé"], echec: ["bad", "À revoir"], arrete: ["neutre", "Arrêté"] };
const depuisSetup = (s, debut, fin) => duree(Math.max(0, (fin || s.maintenant + (Date.now() / 1000 - s.recu)) - debut));

function ligneSetup(s, t, machine) {
  const [cls, texte] = ETAT_SETUP[t.etat] || ETAT_SETUP.attend, ouvert = SU.ouverts.has(t.udid), actif = ["en_cours", "a_toi"].includes(t.etat);
  const n = FAIT_SETUP.includes(t.etat) && t.etat !== "arrete" ? t.total : t.faits + t.echecs;
  const sous = actif && t.etape ? `<span>${esc(t.etape)}</span>${t.detail ? ` · <span>${esc(t.detail)}</span>` : ""} · <span data-brut>${depuisSetup(s, t.etape_debut)}</span>` : t.message ? `<span>${esc(t.message)}</span>` : "";
  let h = `<div class="tel-setup ${t.etat}"><a class="tete-setup" data-setup-ouvrir="${esc(t.udid)}"><b data-brut>${esc(t.nom)}</b><span class="pastille ${cls}">${texte}</span>
    <span class="sous-setup">${sous}</span><span class="n" data-brut>${n}/${t.total}</span>${ic("chevron", ouvert ? "ouvert" : "")}</a>
    <div class="jauge ${t.etat === "echec" ? "bad" : t.etat === "fini" ? "ok" : ""}"><i style="width:${Math.round(100 * n / (t.total || 1))}%"></i></div>`;
  if (t.etat === "a_toi") h += `<div class="bandeau warn">${ic("alerte")}<div><span>${esc(t.detail || "Il a besoin de toi")}</span> <span>La suite reprend toute seule.</span></div><a class="voir" data-m="${esc(machine)}" data-tel="${esc(t.nom)}">Ouvrir l'iPhone</a></div>`;
  if (ouvert) {
    h += `<ol class="etapes-setup">${(t.etapes || []).map((e) => {
      const cle = `${t.udid}/${e.cle}`, img = SU.images[cle];
      return `<li class="${e.etat}">${ICONE_ETAPE[e.etat] || ""}<div><span>${esc(e.nom)}</span>${e.etat === "deja" ? `<small>déjà fait</small>` : e.detail ? `<small>${esc(e.detail)}</small>` : ""}${e.image ? `<a class="voir-image" data-setup-image="${esc(cle)}">${img ? "Masquer l'écran" : "Voir l'écran"}</a>` : ""}${img ? `<img src="${img}" alt="">` : ""}</div>
        <time data-brut>${e.debut && e.etat !== "attend" && e.etat !== "deja" && e.etat !== "saute" ? depuisSetup(s, e.debut, e.fin) : ""}</time></li>`;
    }).join("")}</ol>`;
  }
  return h + `</div>`;
}
function avancementSetup(s, machine) {
  if (!s.tels.length) return "";
  const finis = s.tels.filter((t) => FAIT_SETUP.includes(t.etat)).length, p = avanceSetup(s);
  const actif = s.tels.some((t) => ["en_cours", "a_toi"].includes(t.etat));
  return `<h2>${s.en_cours ? "En ce moment" : "Dernier passage"}</h2><div class="panneau avance-setup"><div class="t"><span class="grand-setup" data-brut>${p} %</span><span data-brut>${finis}/${s.tels.length} iPhone${s.tels.length > 1 ? "s" : ""}</span>
      <span class="droite">${s.arret ? "Arrêt en cours…" : ""}<span data-brut>${depuisSetup(s, s.debut, s.fin)}</span></span>
      ${s.en_cours ? `<button class="btn petit" data-setup="passer" ${actif ? "" : "disabled"}>Passer l'étape</button><button class="btn petit danger" data-setup="arreter" ${s.arret ? "disabled" : ""}>${ic("carre")}Arrêter</button>` : ""}</div>
    <div class="jauge"><i style="width:${p}%"></i></div></div>
    ${s.erreur ? `<div class="bandeau bad">${ic("alerte")}<span>${esc(s.erreur)}</span></div>` : ""}
    <div class="tels-setup">${s.tels.map((t) => ligneSetup(s, t, machine)).join("")}</div>`;
}
function pageSetup() {
  const m = machineSetup(), possibles = machinesSetup();
  const tete = (droite = "") => `<div class="entete" data-tauri-drag-region><div data-tauri-drag-region><h1 data-tauri-drag-region>Setup</h1><p class="sous">Réglages, mise à jour d'iOS, apps et écran d'accueil, posés un iPhone à la fois</p></div><div class="actions-flotte">${droite}</div></div>`;
  if (!m) {
    if (!etat.lu) return tete() + `<div class="vide">Connexion aux machines…</div>`;
    const vieilles = machinesOk().filter((x) => !x.ferme.setup).length;
    return tete() + `<div class="panneau"><div class="vide">${vieilles ? "Le serveur n'est pas à jour : le setup arrive avec sa prochaine mise à jour." : "Le setup lit l'écran des iPhones : il faut un serveur sous Windows ou macOS."}</div></div>`;
  }
  const s = SU.lu[m.machine];
  const choixMachine = possibles.length > 1 ? `<label class="liste">${ic("serveur")}<select id="setup-machine">${possibles.map((x) => `<option ${x.machine === m.machine ? "selected" : ""}>${esc(x.machine)}</option>`).join("")}</select>${ic("chevron")}</label>` : "";
  if (!s) return tete(choixMachine) + `<div class="vide">${SU.erreur ? esc(SU.erreur) : "Lecture du setup…"}</div>`;
  const mod = s.modele, c = SU.choix, tels = m.ferme.telephones || [];
  const inter = (cle, titre, texte) => `<div class="pref"><div><b>${titre}</b><p>${texte}</p></div><button class="interrupteur ${c[cle] ? "on" : ""}" data-setup-choix="${cle}" role="switch" aria-checked="${!!c[cle]}"><i></i></button></div>`;
  const nbRegl = mod.reglages.length, faits = (t) => { const f = s.faits[cleDe(t.udid)] || {}; return mod.reglages.filter((r) => f["reglage." + r]).length; };
  const choisis = tels.filter((t) => SU.tels.has(t.udid)), quelqueChose = c.maj || (c.reglages && nbRegl) || (c.apps && mod.apps.length) || (c.ecran && mod.ecran);
  let h = tete(choixMachine) + avancementSetup(s, m.machine);
  // 1. les iPhones
  h += `<h2>1. Les iPhones</h2><div class="panneau"><div class="t"><span>${choisis.length > 1 ? `${choisis.length} iPhones choisis` : `${choisis.length} iPhone choisi`}</span><span class="droite"><a data-setup-tels="tous">Tous</a><a data-setup-tels="reste">Pas encore faits</a><a data-setup-tels="aucun">Aucun</a></span></div>
    <div class="puces-setup">${tels.map((t) => { const n = faits(t), la = t.etat === "prêt"; return `<button class="puce-setup ${SU.tels.has(t.udid) ? "on" : ""}" data-setup-tel="${esc(t.udid)}" title="${esc(libelle(t))}"><span class="pt ${la ? "ok" : "off"}"></span><b data-brut>${esc(t.nom)}</b><small data-brut>${t.mesures?.ios ? `iOS ${esc(t.mesures.ios)} · ` : ""}${n}/${nbRegl}</small></button>`; }).join("") || `<div class="vide">Aucun iPhone sur cette machine.</div>`}</div></div>`;
  // 2. quoi faire
  h += `<h2>2. Quoi faire</h2><div class="panneau prefs">
    ${inter("maj", "Mettre iOS à jour", "Seulement en Wi-Fi, jamais en 4G. L'iPhone redémarre et se rouvre tout seul.")}
    ${inter("reglages", "Réglages", `${pluriel(nbRegl, "réglage")} dans le modèle`)}
    ${inter("apps", "Apps", mod.apps.length ? `${pluriel(mod.apps.length, "app")} dans le modèle, celles déjà installées sont passées. Le mot de passe Apple reste à toi.` : "Aucune app dans le modèle")}
    ${inter("ecran", "Écran d'accueil", mod.ecran ? "Apps rangées comme sur le modèle" : "Pas encore de modèle : copie un iPhone déjà prêt, plus bas")}
    ${inter("refaire", "Refaire les réglages déjà faits", "Coupé : seul ce qui manque est fait.")}</div>
    <div class="lancer-setup"><button class="btn bleu" data-setup="lancer" ${choisis.length && quelqueChose && !s.en_cours && SU.occupe !== "lancer" ? "" : "disabled"}>${ic("lecture")}<span>${choisis.length ? `Lancer sur ${pluriel(choisis.length, "iPhone")}` : "Choisis des iPhones"}</span></button></div>`;
  // 3. le modèle
  const groupes = [...new Set(s.catalogue.map((r) => r.groupe))];
  h += `<h2>3. Le modèle</h2>${groupes.map((g) => `<div class="panneau prefs"><div class="titre-groupe">${esc(g)}</div>${s.catalogue.filter((r) => r.groupe === g).map((r) => { const on = mod.reglages.includes(r.cle); return `<div class="pref serre"><div><b>${esc(r.nom)}</b>${r.note ? `<p>${esc(r.note)}</p>` : ""}</div><button class="interrupteur ${on ? "on" : ""}" data-setup-reglage="${r.cle}" role="switch" aria-checked="${on}"><i></i></button></div>`; }).join("")}
    ${g === "Réseau" ? `<div class="pref"><div><b>Wi-Fi des téléchargements</b><p>L'iPhone le rejoint avant une mise à jour ou une app. Il doit déjà connaître son mot de passe.</p><div class="ligne-lien champ"><input id="setup-wifi" placeholder="Nom du réseau (SSID)" value="${esc(mod.wifi)}" spellcheck="false" autocomplete="off"><button class="btn" data-setup="wifi">Enregistrer</button></div></div></div>` : ""}</div>`).join("")}`;
  const auChoix = (mod.au_choix || []).flat();
  h += `<div class="panneau prefs"><div class="titre-groupe">Apps</div><div class="apps-setup">${mod.apps.map((a) => `<span class="app-setup"><b data-brut>${esc(a.nom)}</b>${auChoix.includes(a.bundle) ? `<small>une au choix</small>` : ""}<button data-setup-retirer-app="${esc(a.bundle)}" title="Retirer">${ic("croix")}</button></span>`).join("") || `<span class="muet">Aucune app</span>`}</div>
    <div class="ligne-lien champ"><input id="setup-recherche" placeholder="Chercher sur l'App Store" value="${esc(SU.terme)}" spellcheck="false" autocomplete="off"><button class="btn" data-setup="chercher" ${SU.occupe === "chercher" ? "disabled" : ""}>${SU.occupe === "chercher" ? ic("relance", "tourne") : ic("loupe")}Chercher</button></div>
    ${SU.resultats ? `<div class="resultats-setup">${SU.resultats.map((a, i) => { const la = mod.apps.some((x) => x.bundle === a.bundle); return `<div><b data-brut>${esc(a.nom)}</b><small data-brut>${esc(a.editeur || a.bundle)}</small><button class="btn petit" data-setup-ajouter="${i}" ${la ? "disabled" : ""}>${la ? "Ajoutée" : "Ajouter"}</button></div>`; }).join("") || `<span class="muet">Aucune app trouvée</span>`}</div>` : ""}</div>`;
  const prets = tels.filter((t) => t.etat === "prêt");
  h += `<div class="panneau prefs"><div class="titre-groupe">Écran d'accueil</div><div class="pref"><div><b>Copier un iPhone déjà prêt</b><p>${mod.ecran ? `Modèle actuel : ${pluriel((mod.ecran.pages || []).length, "page")}, ${pluriel((mod.ecran.dock || []).length, "app")} dans le dock. ` : ""}Ses apps de l'App Store et leur rangement deviennent le modèle.</p></div>
    <span class="copier-setup"><label class="liste">${ic("tel")}<select id="setup-source"><option value="">Choisir un iPhone</option>${prets.map((t) => `<option value="${esc(t.udid)}">${esc(t.nom)}</option>`).join("")}</select>${ic("chevron")}</label><button class="btn" data-setup="copier" ${SU.occupe === "copier" ? "disabled" : ""}>${SU.occupe === "copier" ? ic("relance", "tourne") : ic("copier")}Copier</button></span></div></div>`;
  return h;
}
document.addEventListener("click", async (e) => {
  const el = etat.vue === "setup" && e.target.closest("[data-setup],[data-setup-ouvrir],[data-setup-image],[data-setup-tels],[data-setup-tel],[data-setup-choix],[data-setup-reglage],[data-setup-retirer-app],[data-setup-ajouter]");
  if (!el || el.disabled) return;
  const d = el.dataset, m = machineSetup(), s = SU.lu[m?.machine];
  if (!s) return;
  const bascule = (x, v) => (x.has(v) ? x.delete(v) : x.add(v));
  if (d.setupOuvrir) { bascule(SU.ouverts, d.setupOuvrir); return rendre(); }
  if (d.setupTel) { bascule(SU.tels, d.setupTel); return rendre(); }
  if (d.setupTels) {
    const manque = (t) => { const f = s.faits[cleDe(t.udid)] || {}; return s.modele.reglages.some((r) => !f["reglage." + r]); };
    SU.tels = new Set((m.ferme.telephones || []).filter((t) => d.setupTels === "tous" || (d.setupTels === "reste" && manque(t))).map((t) => t.udid));
    return rendre();
  }
  if (d.setupChoix) { SU.choix[d.setupChoix] = !SU.choix[d.setupChoix]; localStorage.setItem("setupChoix", JSON.stringify(SU.choix)); return rendre(); }
  if (d.setupImage) {
    if (SU.images[d.setupImage]) delete SU.images[d.setupImage];
    else try { SU.images[d.setupImage] = await invoke("setup_image", { machine: m.machine, tel: d.setupImage }); } catch (err) { toast(String(err)); }
    return rendre();
  }
  if (d.setupReglage) {
    const k = d.setupReglage, on = !s.modele.reglages.includes(k);
    if (on && k === "touch_id_supprime" && !(await confirmer({ titre: "Supprimer les empreintes ?", texte: "Les doigts enregistrés sont effacés de chaque iPhone. Pour les remettre, il faudra reposer le doigt dessus.", bouton: "Ajouter au modèle", danger: true }))) return;
    // deux réglages contraires : le dernier choisi l'emporte
    const contraire = { apparence_clair: "apparence_sombre", apparence_sombre: "apparence_clair", toucher: "assistivetouch_coupe", assistivetouch_coupe: "toucher" }[k];
    return changerModele((x) => { x.reglages = x.reglages.filter((r) => r !== k && !(on && r === contraire)); if (on) x.reglages.push(k); });
  }
  if (d.setupRetirerApp) return changerModele((x) => { x.apps = x.apps.filter((a) => a.bundle !== d.setupRetirerApp); });
  if (d.setupAjouter !== undefined) { const a = SU.resultats[+d.setupAjouter]; return changerModele((x) => { x.apps.push({ nom: a.nom, id: a.id, bundle: a.bundle }); }); }
  if (d.setup === "wifi") { const nom = document.getElementById("setup-wifi").value.trim(); await changerModele((x) => { x.wifi = nom; }); return toast(nom ? `Wi-Fi « ${nom} » enregistré` : "Wi-Fi retiré du modèle"); }
  if (d.setup === "chercher") return chercherAppSetup();
  if (d.setup === "copier") {
    const udid = document.getElementById("setup-source").value;
    if (!udid) return toast("Choisis d'abord un iPhone");
    if ((s.modele.ecran || s.modele.apps.length) && !(await confirmer({ titre: "Remplacer le modèle ?", texte: "La liste des apps et l'écran d'accueil du modèle sont remplacés par ceux de cet iPhone.", bouton: "Remplacer" }))) return;
    SU.occupe = "copier"; rendre();
    if (await agirSetup("copier", { tel: udid })) toast("Modèle copié");
    SU.occupe = ""; return rendre();
  }
  if (d.setup === "passer") { await agirSetup("passer"); return lireSetup(); }
  if (d.setup === "arreter") { await agirSetup("arreter"); toast("Arrêt : l'iPhone en cours est reverrouillé"); return lireSetup(); }
  if (d.setup === "lancer") {
    const tels = (m.ferme.telephones || []).filter((t) => SU.tels.has(t.udid)), c = SU.choix;
    const quoi = [c.maj && "mise à jour d'iOS", c.reglages && s.modele.reglages.length && "réglages", c.apps && s.modele.apps.length && "apps", c.ecran && s.modele.ecran && "écran d'accueil"].filter(Boolean).map((x) => tr(x)).join(", ");
    if (!(await confirmer({ titre: tr(`Lancer sur ${pluriel(tels.length, "iPhone")} ?`), texte: `<span data-brut>${esc(quoi)}</span><br><span>Un iPhone à la fois : il s'ouvre, puis se reverrouille avant le suivant.</span>${c.maj ? `<br><span>Ceux qui ne sont pas à jour vont redémarrer.</span>` : ""}`, bouton: "Lancer" }))) return;
    SU.occupe = "lancer"; rendre();
    const r = await agirSetup("lancer", { tels: tels.map((t) => t.udid), reglages: c.reglages, apps: c.apps, maj: c.maj, ecran: c.ecran && !!s.modele.ecran, refaire: c.refaire });
    SU.occupe = "";
    if (r) { SU.tels.clear(); SU.ouverts.clear(); SU.images = {}; document.getElementById("page").scrollTop = 0; }
    return lireSetup();
  }
});
async function chercherAppSetup() {
  SU.terme = document.getElementById("setup-recherche").value.trim();
  if (!SU.terme) { SU.resultats = null; return rendre(); }
  SU.occupe = "chercher"; rendre();
  const r = await agirSetup("apps", { terme: SU.terme });
  SU.resultats = r?.apps || null; SU.occupe = ""; rendre();
}
document.addEventListener("keydown", (e) => { if (e.key === "Enter" && e.target.id === "setup-recherche") chercherAppSetup(); });
document.addEventListener("change", (e) => {
  if (e.target.id !== "setup-machine") return;
  SU.machine = e.target.value; localStorage.setItem("setupMachine", SU.machine);
  SU.tels.clear(); SU.ouverts.clear(); SU.resultats = null; lireSetup(); rendre();
});

// ---------------------------------------------------------------- nouvel iPhone
const ETAPES = [
  ["Détecté sur l'USB", /^détecté$/],
  ["« Se fier » touché", /Se fier.*touché/],
  ["Mode développeur activé", /^mode développeur activé$/],
  ["Image développeur montée", /^image développeur montée$/],
  ["Inscription chez Apple", /^activé par Apple$/],
  ["Signature de WDA refaite avec cet iPhone", /^WDA re-signé/],
  ["WDA installé, puis lancé", /^prêt$/],
  ["Prêt · verrouillé, WDA en veille", /^prêt$/],
];
function etapeArrivee(a) {
  if (a.adoption) {
    const t = a.adoption.texte || "";
    if (/Se fier/.test(t) && !/touché/.test(t)) return 1;
    if (/mode développeur/.test(t) && !/activé/.test(t)) return 2;
    return 3;
  }
  if (a.installation) return 6;
  return a.apple.etape === "signature" ? 5 : 4;
}
// Heure à laquelle l'étape s'est finie : historique gardé par la ferme (survit à ses redémarrages)
const accessoiresOk = () => JSON.parse(localStorage.getItem("accessoiresOk") || "[]");
function heureDe(a, i) {
  const motif = ETAPES[i][1];
  const etapes = (a.histoire && a.histoire.etapes) || (a.adoption && a.adoption.etapes) || [];
  const e = [...etapes].reverse().find((x) => motif.test(x.titre));
  if (!e) return "";
  const jour = e.heure.slice(0, 10) === new Date().toLocaleDateString("sv-SE") ? "" : new Date(e.heure.replace(" ", "T")).toLocaleDateString("fr-FR", { day: "numeric", month: "short" }) + " ";
  return jour + e.heure.slice(11, 16);
}
function debutEtape(a) {
  const etapes = (a.histoire && a.histoire.etapes) || [];
  const inscrit = etapes.find((x) => x.titre === "inscrit chez Apple");
  if (a.apple && a.apple.inscrit) return Date.parse(a.apple.inscrit);
  if (inscrit) return Date.parse(inscrit.heure.replace(" ", "T"));
  return null;
}

function pageArrivee() {
  const a = arrivees().find((x) => x.cle === etat.arrivee);
  // après Cmd+R, les fermes ne sont pas encore relues : ne pas conclure trop tôt
  if (!a && !etat.lu) return `<div class="vide">Connexion aux machines…</div>`;
  if (!a) {
    // arrivée finie : on passe directement à la page de l'iPhone, entré dans la ferme
    const t = telephones().find((x) => x.udid && cleDe(x.udid) === etat.arrivee);
    if (t) { setTimeout(() => aller("tel", { machine: t.machine, tel: t.nom })); return `<div class="vide">Ouverture de ${esc(t.nom)}…</div>`; }
    // ni en arrivée ni dans la ferme : sa machine redémarre (mise à jour, Cmd+R pendant sa relecture) ou il est
    // débranché. Jamais « terminé » sans l'iPhone dans la ferme : la page reprend dès qu'il réapparaît.
    return `<div class="arrivee-finie"><span class="arrivee-finie-coche attente">${ic("relance", "tourne")}</span><h2>En attente de l'iPhone</h2>
      <p>Sa machine ne le liste pas pour l'instant : elle redémarre, ou l'iPhone est débranché. Cette page reprend dès qu'il réapparaît.</p><button class="btn" data-vue="flotte">Voir la flotte</button></div>`;
  }
  const n = etapeArrivee(a);
  const sansSignature = !a.apple && !a.installation && etat.flotte.find((m) => m.machine === a.machine)?.ferme?.signer_auto === false;
  // même en-tête que les autres pages : le nom de l'iPhone, sa machine, et la cloche à droite
  const sous = `<a class="lien-machine" data-vue="flotte" data-machine="${esc(a.machine)}">${esc(a.machine)}</a>` + esc([modele(a.modele), a.ios && "iOS " + a.ios, "nouveau"].filter(Boolean).map((x) => " · " + x).join(""));
  let h = `<div class="entete entete-tel" data-tauri-drag-region><div class="titre-tel" data-tauri-drag-region><h1 data-tauri-drag-region><span class="nom-tel">${esc(a.nom || modele(a.modele) || "Nouvel iPhone")}</span><small class="sous-tel" data-tauri-drag-region>${sous}</small></h1></div>
    <div class="actions-flotte"><span class="pastille info">Étape ${n + 1} sur ${sansSignature ? 6 : ETAPES.length}</span>${pastilleEnCours(a.machine)}</div></div>
    <div class="arrivee-fiche">${ficheMateriel(a.adoption?.details)}<span class="udid-arrivee selectionnable">${esc(a.udid || "")}</span></div>
    <div class="panneau" style="padding:22px 24px 10px"><div class="chrono">`;
  ETAPES.forEach(([titre], i) => {
    // signature coupée sur cette ferme : il s'arrête prêt en CoreDevice, la signature se fait à la demande
    if (sansSignature && i > 4) return;
    if (sansSignature && i === 4) {
      h += `<span class="coche" data-coche="${esc(a.cle)}:${i}"></span><div class="titre-e futur">Prêt en CoreDevice<p class="sous-e">${tactile ? "Signature à la demande : appui long sur l'iPhone › « Signer cet iPhone (WDA)… »" : "Signature à la demande : clic droit sur l'iPhone › « Signer cet iPhone (WDA)… »"}</p></div><span class="heure"></span>`;
      return;
    }
    const fait = i < n;
    h += `<span class="coche ${fait ? "ok" : i === n ? "actif" : ""}" data-coche="${esc(a.cle)}:${i}">${fait ? ic("coche") : ""}</span>`;
    const debut = debutEtape(a);
    if (i === n) h += `<div>${carteEnCours(a, i)}</div><span class="heure">${a.apple && debut ? "depuis " + duree(Date.now() / 1000 - debut / 1000) : ""}</span>`;
    else h += `<div class="titre-e ${fait ? "" : "futur"}">${esc(titre)}</div><span class="heure">${fait ? esc(heureDe(a, i)) : ""}</span>`;
    // à faire sur l'iPhone, invisible pour la ferme : une coche à cocher soi-même
    if (i === 1) {
      const ok = accessoiresOk().includes(a.cle);
      h += `<span class="coche ${ok ? "ok" : ""}" data-coche="${esc(a.cle)}:accessoires">${ok ? ic("coche") : ""}</span><div class="titre-e ${ok ? "" : "futur"}">Accessoires USB : « Toujours autoriser »
        <p class="sous-e">Réglages › Confidentialité et sécurité › Accessoires. Sinon l'iPhone coupe l'USB une heure après le verrouillage. À cocher toi-même : la ferme ne peut pas le vérifier.</p></div>
        <span class="heure">${ok ? "" : `<button class="btn petit" data-accessoires="${esc(a.cle)}">C'est fait</button>`}</span>`;
    }
  });
  h += `</div></div>`;
  // Nom et notification (le nom se change dès que l'iPhone est dans la ferme)
  const veut = etat.notifier.includes(a.machine + "/" + a.cle);
  h += `<div class="panneau pied-arrivee">
    ${a.tel ? `<form id="renommer" data-m="${esc(a.machine)}" data-tel="${esc(a.tel.nom)}"><input name="nom" value="${esc(a.tel.nom)}" autocomplete="off" spellcheck="false" maxlength="40"><button class="btn" type="submit">Renommer</button></form>`
      : `<span class="muet">Le nom se choisit dès que l'iPhone est entré dans la ferme.</span>`}
    <button class="btn ${veut ? "" : "bleu"}" data-notifier="${esc(a.machine + "/" + a.cle)}">${veut ? ic("coche") + "Tu seras prévenu" : "Notifier quand prêt"}</button></div>`;
  return h;
}

function carteEnCours(a, i) {
  if (a.installation) {
    const t = a.tel;
    return `<div class="encours"><b>${esc(ETAPES[i][0])}</b><p>La ferme installe WDA signé pour cet iPhone, puis le lance. Il faut internet sur l'iPhone : iOS vérifie la signature au premier lancement.</p><div class="defile"></div><div class="pied"><span>${esc(t ? libelle(t) + (t.message ? " · " + t.message : "") : "")}</span></div></div>`;
  }
  if (a.adoption?.accord === false) {
    return `<div class="encours"><b>En attente de ton accord</b><p>Cet iPhone est seulement affiché : la ferme ne lui demande rien (ni « Se fier », ni mode développeur, ni inscription chez Apple) tant que tu ne l'as pas ajouté.</p>
      <div class="pied"><button class="btn petit" data-arrivee-non="${esc(a.cle)}">Ignorer pour toujours</button><button class="btn petit bleu" data-arrivee-oui="${esc(a.cle)}">Ajouter à la ferme</button></div></div>`;
  }
  if (a.adoption) {
    const t = a.adoption.texte || "";
    const refuse = a.adoption.refus === true || /Ne pas se fier/.test(t);
    const aide = refuse ? "« Ne pas se fier » a été touché. La question revient toute seule dans quelques secondes (la machine coupe et rétablit l'iPhone sur l'USB) : touche alors « Se fier » sur l'iPhone déverrouillé."
      : /Se fier/.test(t) && !/touché/.test(t) ? "Déverrouille l'iPhone, touche « Se fier » puis tape son code."
      : /mode développeur/.test(t) && /à distance/.test(t) ? "L'iPhone redémarre tout seul. Ensuite : déverrouille-le, confirme « Activer » et tape le code."
      : /mode développeur/.test(t) && !/activé/.test(t) ? "Réglages › Confidentialité et sécurité › Mode développeur. L'iPhone redémarre, puis confirme « Activer »."
      : "Image développeur et réglages : rien à faire.";
    // absent de l'USB : redémarrage (il revient en moins d'une minute) ou débranché (arrivée arrêtée à 90 s)
    const abs = a.adoption.absent;
    const pied = refuse && !abs ? `<span class="warn-t">« Ne pas se fier » touché · nouvelle demande automatique</span>` : abs ? `<span class="warn-t">plus sur l'USB depuis ${abs} s : redémarrage en cours ou débranché ? Arrêt à 90 s s'il ne revient pas</span>` : `<span>${esc(t)}</span>`;
    // « Se fier » fermé ou parti avec le verrouillage : le bouton refait apparaître la question sur l'iPhone
    const renvoi = /Se fier/.test(t) && !/touché/.test(t) && !abs ? `<button class="btn petit" data-redemander-confiance="${esc(a.cle)}">${ic("relance")}Redemander « Se fier »</button>` : "";
    return `<div class="encours"><b>${esc(ETAPES[i][0])}</b><p>${esc(aide)}</p><div class="defile"></div><div class="pied">${pied}${renvoi}</div></div>`;
  }
  const ap = a.apple;
  if (ap.erreur) return `<div class="encours" style="border-color:var(--bad)"><b>${esc(ETAPES[i][0])}</b><p class="bad-t">${esc(ap.texte)}</p><div class="pied"><span>nouvel essai dans 1 min</span></div></div>`;
  if (ap.etape === "signature") return `<div class="encours"><b>${esc(ETAPES[i][0])}</b><p>Nouveau profil chez Apple avec cet iPhone, puis WDA re-signé pour toute la flotte.</p><div class="defile"></div></div>`;
  return `<div class="encours"><b>Inscription chez Apple</b>
    <p>Apple vérifie l'appareil. Ça prend parfois quelques minutes, parfois jusqu'à 72 h. Tu peux fermer l'app : la suite se fera toute seule.</p>
    <div class="defile"></div>
    <div class="pied"><span>État Apple : ${ap.etat_apple === "PROCESSING" ? "traitement en cours" : esc(ap.etat_apple || "inscription")}</span>
    <span data-compte="${ap.verifie || 0}" data-prochain="${ap.prochain || 0}"></span></div></div>`;
}

function majComptes() {
  const maintenant = Date.now() / 1000;
  document.querySelectorAll("[data-compte]").forEach((el) => {
    const v = +el.dataset.compte, p = +el.dataset.prochain;
    if (v) el.textContent = `vérifié il y a ${duree(maintenant - v)} · prochain dans ${duree(Math.max(0, p - maintenant))}`;
  });
}

// ---------------------------------------------------------------- fiche d'un iPhone
// La fiche : à gauche le vrai écran en direct (page de la session, vidéo H.264 et doigt), qui n'est jamais
// redessiné tant qu'on reste sur ce téléphone ; à droite l'état, les mesures, les tests et le journal.
function pageTel() {
  const t = trouverTel(etat.machine, etat.tel);
  if (!t) {
    // sa machine redémarre (ou n'a pas encore relancé cet iPhone) : on le dit, il revient tout seul
    const m = etat.flotte.find((x) => x.machine === etat.machine), sec = m ? redemarrage(m) : null;
    if (m && (sec !== null || (m.ok && Date.now() - (etat.vuOk[m.machine] || 0) < 60000 && !m.ferme?.telephones?.length)))
      return `<div class="introuvable">${blocRedemarrage(m, sec)}</div>`;
    return `<div class="introuvable"><div class="vide-ecran">${ic("tel")}<b>iPhone introuvable</b><small>${esc(etat.tel || "")} n'est plus dans la flotte.</small><a class="btn" data-vue="flotte">Retour à la flotte</a></div></div>`;
  }
  return `<div id="tete-tel">${teteTel(t)}</div>
    <div class="fiche"><div id="gauche">${gaucheTel(t)}</div><div id="droite">${droiteTel(t)}</div></div>`;
}
// Renommer : le nom du titre devient modifiable sur place (Entrée enregistre, Échap annule, clic ailleurs enregistre)
function editerNom() {
  const el = document.querySelector("#tete-tel .nom-tel");
  if (!el || el.isContentEditable) return;
  const avant = el.textContent;
  el.contentEditable = "plaintext-only";
  el.classList.add("edition");
  el.focus();
  getSelection().selectAllChildren(el);
  let fini = false;
  const finir = async (garder) => {
    if (fini) return; fini = true;
    el.removeEventListener("keydown", touche); el.removeEventListener("blur", sortie);
    const nom = el.textContent.replace(/\s+/g, " ").trim().slice(0, 40);
    el.contentEditable = "false"; el.classList.remove("edition"); etat.renommage = null;
    getSelection().removeAllRanges();
    if (!garder || !nom || nom === avant) { el.textContent = avant; return rendre(); }
    el.textContent = nom; el.classList.add("enregistre");
    try {
      await invoke("renommer", { machine: el.dataset.m, tel: avant, nom });
      if (etat.vue === "tel" && etat.tel === avant) etat.tel = nom;
      toast(`${avant} s'appelle maintenant ${nom}`);
    } catch (e) { el.textContent = avant; toast(String(e), 6000); }
    el.classList.remove("enregistre");
    await lireFlotte(); rendre();
  };
  const touche = (e) => {
    if (e.key === "Enter") { e.preventDefault(); finir(true); }
    else if (e.key === "Escape") { e.preventDefault(); finir(false); }
  };
  const sortie = () => finir(true);
  el.addEventListener("keydown", touche);
  el.addEventListener("blur", sortie);
}
// En-tête de la fiche, comme celui de la flotte : « ‹ nom » (retour), puis image de l'écran, verrou et cloche
function teteTel(t) {
  const cle = t.machine + "/" + t.nom, m = t.mesures || {}, pret = t.etat === "prêt";
  const sous = `<a class="lien-machine" data-vue="flotte" data-machine="${esc(t.machine)}">${esc(t.machine)}</a>` + esc([modele(m.modele), m.ios && "iOS " + m.ios].filter(Boolean).map((x) => " · " + x).join(""));
  // même ligne dans les deux cas : la flèche reste, le champ prend la place exacte du nom (rien ne bouge)
  const titre = `<h1 data-tauri-drag-region><span class="nom-tel" data-m="${esc(t.machine)}" data-tel="${esc(t.nom)}" spellcheck="false" title="Double-clic pour renommer">${esc(t.nom)}</span><small class="sous-tel" data-tauri-drag-region>${sous}</small></h1>`;
  const allume = etat.sombre[cle] === false;
  const occupeD = etat.occupe[cle + "deverrouiller"], occupeV = etat.occupe[cle + "verrouiller"];
  // Écran allumé sans WDA : rien ne dit s'il est verrouillé (iOS 27 ne le dit pas), les deux boutons
  const verrou = allume && !t.wda
    ? `<div class="duo-verrou"><button class="btn bleu" data-g="deverrouiller" title="Déverrouiller" ${pret && !occupeD ? "" : "disabled"}>${occupeD ? ic("relance", "tourne") : ic("ouvert")}Déverrouiller</button><button class="btn bleu carre" data-g="verrouiller" title="Verrouiller" aria-label="Verrouiller" ${pret && !occupeV ? "" : "disabled"}>${occupeV ? ic("relance", "tourne") : ic("cadenas")}</button></div>`
    : allume
    ? `<button class="btn" data-g="verrouiller" title="Verrouiller" ${pret && !etat.occupe[cle + "verrouiller"] ? "" : "disabled"}>${etat.occupe[cle + "verrouiller"] ? ic("relance", "tourne") : ic("cadenas")}Verrouiller</button>`
    : `<button class="btn bleu" data-g="deverrouiller" title="Déverrouiller" ${pret && !etat.occupe[cle + "deverrouiller"] ? "" : "disabled"}>${etat.occupe[cle + "deverrouiller"] ? ic("relance", "tourne") : ic("ouvert")}Déverrouiller</button>`;
  const retour = `<button class="retour-mobile" data-vue="flotte" ${etat.hautListe?.machine ? `data-machine="${esc(etat.hautListe.machine)}"` : ""} aria-label="Retour à la flotte">${ic("chevron")}</button>`;
  return `<div class="entete entete-tel" data-tauri-drag-region>${retour}<div class="titre-tel" data-tauri-drag-region>${titre}</div>
    <div class="actions-flotte">${boutonSigner(t)}<div class="groupe-affichage">${selecteurTel(t)}</div>${verrou}${pastilleEnCours(t.machine)}</div></div>`;
}
// Le cadre dépend du modèle, connu parfois après l'ouverture de la fiche (iPhone qu'on vient de brancher)
const formeCadre = (mod) => (aBoutonHome(mod) ? "home" : mod ? "plein" : "");
function gaucheTel(t) {
  const cle = t.machine + "/" + t.nom;
  const pret = t.etat === "prêt";
  const url = etat.directs[cle] ? etat.directs[cle] + paramCamera(t) : etat.directs[cle];
  // dans l'app : une place vide, la vue séparée de l'écran est posée dessus (placerVueEcran)
  const ecran = pret && url ? (VUE_SEPAREE ? `<div class="place-ecran" data-url="${esc(url)}"></div>` : `<iframe src="${esc(url)}" allow="autoplay" data-url="${esc(url)}"></iframe>`)
    : ["démarrage", "en file"].includes(t.etat) ? `<div class="rien">${suiviDemarrage(t)}</div>`
    : `<div class="rien">${ic(pret ? "sablier" : t.etat === "débranché" ? (t.wifi ? "wifi" : "prise") : ton(t) === "bad" ? "alerte" : "sablier")}${pret ? "Connexion à l'écran…" : `<b>${esc(libelle(t))}</b>${t.message ? `<small>${esc(t.message)}</small>` : ""}${t.etat === "débranché" && t.wifi ? `<button class="btn bleu" data-g="ouvrir" ${etat.occupe[cle + "ouvrir"] ? "disabled" : ""}>${ic("wifi")}Piloter en Wi-Fi</button>` : ""}`}</div>`;
  const b = (action, icone, texte, nom = "") =>
    `<button class="btn" data-g="${action}" data-nom="${nom}" title="${texte}" aria-label="${texte}" ${pret && !etat.occupe[cle + action] ? "" : "disabled"}>${etat.occupe[cle + action + nom] ? ic("relance", "tourne") : ic(icone)}</button>`;
  const lat = (cls, action, texte, nom = "") => `<button class="lat ${cls}" data-g="${action}" data-nom="${nom}" title="${texte}" aria-label="${texte}" ${pret ? "" : "disabled"}></button>`;
  // Rayon des coins de l'écran rapporté à sa largeur, selon le modèle (points Apple : rayon / largeur)
  const mod = (t.mesures || {}).modele || "";
  const coin = /^iPhone1[3-4],1$/.test(mod) ? 44 / 375 : /^iPhone1[5-7],/.test(mod) ? 55 / 393 : /^iPhone1[0-2],|^iPhone8,|^iPhone9,/.test(mod) ? 39 / 375 : 47.33 / 390;
  // iPhone à bouton home (SE, 8 et avant) : écran 16/9, écouteur en haut, bouton home cliquable en bas
  const home = aBoutonHome(mod);
  const face = home ? `<i class="ecouteur"></i><button class="home-tel" data-home-tel title="Accueil (double clic : apps ouvertes)" aria-label="Accueil" ${pret ? "" : "disabled"}></button>` : "";
  return `<div class="cadre ${home ? "a-home" : ""}" style="--coin:${coin.toFixed(4)}" data-forme="${formeCadre(mod)}" data-cle="${esc(cle)}" data-url="${esc(url || "")}">${face}${lat("vol-plus", "bouton", "Volume +", "volumeUp")}${lat("vol-moins", "bouton", "Volume −", "volumeDown")}${lat("lateral", "verrouiller", "Bouton latéral : verrouiller")}<div class="vitre">${ecran}${htmlCamera(t)}${pret && url && etat.cliches[cle] ? `<img class="cliche" src="${etat.cliches[cle]}" alt="" draggable="false">` : ""}<div class="voile" ${pret && url ? "" : "hidden"}><span class="rond-attente"></span><span class="texte">Connexion à l'écran…</span></div><div class="panne" hidden>${ic("alerte")}<b></b><p></p><button class="btn" data-reessayer>Réessayer</button></div><div class="eteint-direct" hidden>${ic("cadenas")}<b>Écran éteint</b><p>L'iPhone est en veille. Allume-le pour voir son écran.</p><button class="btn" data-g="deverrouiller">${ic("ouvert")}Déverrouiller</button></div></div></div>
    <div class="boutons-tel">${b("bouton", "apps", "Apps (sélecteur)", "apps")}${b("bouton", "maison", "Accueil", "accueil")}${etat.sombre[cle] === false ? b("verrouiller", "cadenas", "Verrouiller") : b("deverrouiller", "ouvert", "Déverrouiller")}</div>`;
}
// La caméra avant à dessiner sur l'écran, selon le modèle (le direct la pose sur l'image) : Dynamic Island, encoche
// étroite (13, 14, 16e) ou large (X à 12) ; rien pour un iPhone à bouton home (l'objectif est sur le cadre)
function htmlCamera(t) {
  const f = paramCamera(t).replace("&camera=", "");
  return f ? `<i class="camera-tel ${f.startsWith("ile") ? "ile " + f : f}">${f.startsWith("ile") ? "" : "<b></b>"}<i></i></i>` : "";
}
function paramCamera(t) {
  const m = /^iPhone(\d+),(\d+)$/.exec((t.mesures || {}).modele || "");
  if (!m || aBoutonHome(m[0])) return "";
  const [maj, min] = [+m[1], +m[2]];
  const forme = (maj === 15 && min >= 2 && min <= 5) || maj === 16 || (maj === 17 && min !== 5) || maj >= 18 ? "ile"
    : (maj === 14 && [2, 3, 4, 5, 7, 8].includes(min)) || (maj === 17 && min === 5) ? "encoche"
    : maj >= 10 && maj <= 13 ? "encoche-large" : "";
  // 16 Pro, 16 Pro Max et la gamme 17 (écran de 402 points et plus) : l'île est plus bas, à 14 points du haut
  // (mesuré sur une capture d'un 17 Pro, où iOS dessine l'île quand elle affiche le cadenas)
  const basse = forme === "ile" && ((maj === 17 && (min === 1 || min === 2)) || maj >= 18);
  return forme ? `&camera=${basse ? "ile-basse" : forme}` : "";
}
// Affichage permanent (always-on) : 14 Pro et Pro Max, 15 Pro, 16 Pro, gamme 17. Le service d'affichage de
// CoreDevice et WDA ne le captent pas (image noire, 1 i/s) : l'app montre alors la capture de l'écran verrouillé.
function aAffichagePermanent(mod) {
  const m = /^iPhone(\d+),(\d+)$/.exec(mod || "");
  if (!m) return false;
  const [maj, min] = [+m[1], +m[2]];
  return (maj === 15 && (min === 2 || min === 3)) || ((maj === 16 || maj === 17) && (min === 1 || min === 2)) || maj >= 18;
}
// iPhone à bouton home et Touch ID d'après son modèle : 5s à 8 Plus, SE 1re à 3e génération (iPhone10,3/10,6 : X)
function aBoutonHome(mod) {
  const m = /^iPhone(\d+),(\d+)$/.exec(mod || "");
  if (!m) return false;
  const [maj, min] = [+m[1], +m[2]];
  return (maj >= 6 && maj <= 9) || (maj === 10 && min !== 3 && min !== 6) || (maj === 12 && min === 8) || (maj === 14 && min === 6);
}
// Bouton home du cadre : un clic, l'accueil ; deux clics, les apps ouvertes
let clicHome = null;
document.addEventListener("click", (e) => {
  const b = e.target.closest("[data-home-tel]");
  if (!b || b.disabled) return;
  e.stopPropagation();
  if (clicHome) { clearTimeout(clicHome); clicHome = null; return faireGeste(etat.machine, etat.tel, "bouton", { nom: "apps" }); }
  clicHome = setTimeout(() => { clicHome = null; faireGeste(etat.machine, etat.tel, "bouton", { nom: "accueil" }); }, 280);
});
// Les sources de l'image proposées par ios-scrcpy, téléphone par téléphone
const MODES_VIDEO = [
  ["wda", "WDA", "Vidéo H.264 encodée par l'iPhone. Le pilotage passe par WDA."],
  ["quicktime", "QuickTime", "Recopie USB façon QuickTime : nette et fluide. Passe l'iPhone en mode recopie."],
  ["coredevice", "CoreDevice", "Service d'affichage d'iOS 27 et plus, sans WDA pour l'image."],
  ["captures", "Captures", "Une capture d'écran par image, environ 1 par seconde. Le plus sobre."],
];
const machineDe = (t) => machinesOk().find((m) => m.machine === t.machine);
function blocVideo(t) {
  const cle = t.machine + "/" + t.nom;
  const occupe = etat.occupe[cle + "video"];
  const actuel = MODES_VIDEO.find((m) => m[0] === t.video) || MODES_VIDEO[0];
  return `<div class="panneau"><div class="t">${ic("direct")}Image de l'écran<span class="droite">${occupe ? "changement de flux…" : t.video_choisie ? "choisi pour cet iPhone" : "réglage de la ferme"}</span></div>
    <div class="segments">${MODES_VIDEO.map(([v, l]) => { const f = machineDe(t)?.ferme || {}, ios = parseInt((t.mesures || {}).ios || "0", 10);
      // qvh (QuickTime sous Linux) : pas d'image avec iOS 27, et l'iPhone reste en mode recopie (essai du 09/12/2026)
      // modes hors de la session Rust : il faut la V1 (Python, ios_scrcpy.py) sur la machine
      const v1 = Array.isArray(f.modes_rust) && !f.modes_rust.includes(v) && f.python === false;
      const raison = v1 ? `Ce mode passe par la V1 (Python), pas installée sur ${t.machine}`
        : v !== "quicktime" ? "" : f.quicktime === false ? `QuickTime sous Linux demande qvh, pas installé sur ${t.machine}`
        : f.systeme === "linux" && ios >= 27 ? "QuickTime sous Linux (qvh) n'envoie pas d'image avec iOS 27" : "";
      const absent = !!(raison || (v === "coredevice" && cdImpossible(ios)));
      return `<button data-video="${v}" class="${v === t.video ? "actif" : ""}" ${occupe || absent ? "disabled" : ""} ${absent ? `title="${esc(raison || CD_IOS)}"` : ""}>${occupe === v ? ic("relance", "tourne") : ""}${l}</button>`; }).join("")}</div>
    <p class="aide-video">${esc(actuel[2])}</p></div>`;
}
// Flux vidéo CoreDevice (service d'affichage) : seulement à partir d'iOS 27 : en iOS 26 le service existe mais sans vidéo (version inconnue : laissé possible)
const CD_IOS = "CoreDevice demande iOS 27 ou plus";
const cdImpossible = (ios) => ios > 0 && ios < 27;
async function choisirVideo(mode, t = trouverTel(etat.machine, etat.tel)) {
  if (!t || t.video === mode) return;
  const cle = t.machine + "/" + t.nom;
  etat.occupe[cle + "video"] = mode; rendre();
  try {
    await invoke("video", { machine: t.machine, tel: t.nom, mode });
    delete etat.directs[cle]; delete etat.sourcesDirect[cle]; delete etat.sombre[cle]; delete etat.sombreDirect[cle];
    toast(`${t.nom} : image par ${MODES_VIDEO.find((m) => m[0] === mode)[1]}`);
  } catch (e) { toast(String(e), 7000); }
  etat.occupe[cle + "video"] = false;
  await lireFlotte();
  rendre();
}
function droiteTel(t) {
  const cle = t.machine + "/" + t.nom;
  const m = t.mesures || {}, inf = (etat.infos[cle] || {}).infos || {}, tests = etat.tests[cle] || t.dernier_test || {};
  const pret = t.etat === "prêt";
  const occ = (g) => (etat.occupe[cle + g] ? "disabled" : "");
  const tourne = (g) => (etat.occupe[cle + g] ? ic("relance", "tourne") : "");
  // Prêt : rien à dire (le délai de verrouillage se règle dans Paramètres) ; sinon l'étape en cours
  const statut = !pret ? `<div class="statut">${esc(t.message || libelle(t))}</div>` : "";
  // valeur longue (« chez Apple », « 12/12/27 ») : plus petite quand les cinq tuiles sont serrées
  const tuile = (l, val, cls = "", titre = "") => `<div class="tuile"${titre ? ` title="${esc(titre)}"` : ""}><div class="l">${l}</div><div class="v ${cls}${String(val).length > 6 ? " long" : ""}">${val}</div></div>`;
  // WDA signé pour cet iPhone : jusqu'à quand le profil de la ferme le couvre (orange à moins de 7 jours)
  const tuileSignature = (t) => {
    const p = etat.flotte.find((x) => x.machine === t.machine)?.ferme?.profil_wda;
    if (t.signature_en_cours) return tuile("Signature WDA", "chez Apple", "warn", t.signature?.texte || "Inscription chez Apple puis WDA re-signé");
    if (t.signe === false) return tuile("Signature WDA", "non signé", "bad", "Le profil de WDA de ce serveur ne couvre pas cet iPhone");
    if (t.signe !== true || !p?.expire) return tuile("Signature WDA", "—");
    const fin = new Date(p.expire * 1000), jours = Math.floor((fin - Date.now()) / 86400000);
    const titre = `Profil ${p.equipe ? "de l'équipe " + p.equipe + " " : ""}valable jusqu'au ${fin.toLocaleDateString("fr-FR")} · ${p.iphones} iPhone(s) couverts`;
    if (jours < 0) return tuile("Signature WDA", "expirée", "bad", titre);
    return tuile("Signature WDA", jours < 60 ? `${jours} j` : fin.toLocaleDateString("fr-FR", { day: "2-digit", month: "2-digit", year: "2-digit" }), jours < 7 ? "warn" : "", titre);
  };
  const ligneTest = (nom, r, d) => `<div class="test"><span class="coche ${r ? (r.ok ? "ok" : "bad") : ""}">${r ? ic(r.ok ? "coche" : "croix") : ""}</span>${nom}<span class="d">${r ? esc(d(r)) : "—"}</span></div>`;
  const journal = (machinesOk().find((x) => x.machine === t.machine)?.ferme.journal || [])
    .filter((l) => l.tel === t.nom || cleDe(l.tel) === cleDe(t.udid)).slice(-80).reverse();
  const onglet = ongletTel();
  let corps = "";
  if (onglet === "outils") corps = blocOutils(t);
  else if (onglet === "apps") corps = blocApps(t, false);
  else if (onglet === "lancer") corps = blocApps(t, true);
  else if (onglet === "tests") {
    const carteTest = (icone, nom, r, d) => `<div class="carte-test ${r ? (r.ok ? "ok" : "bad") : ""}"><span class="ico">${ic(icone)}</span><b>${nom}</b><small>${r ? (r.ok ? "OK · " : "Échec · ") + esc(d(r)) : "pas encore testé"}</small></div>`;
    corps = `<div class="grille-tests">
        ${carteTest("cle", "WDA", tests.wda, (r) => (r.ok ? "répond" : "ne répond pas"))}
        ${carteTest("direct", "Doigt HID", tests.doigt, (r) => (r.ok ? "branché" : "absent"))}
        ${carteTest("ouvert", "Code", tests.deverrouillage, (r) => (r.ms / 1000).toFixed(1) + " s")}
        ${carteTest("appareil", "Image", tests.image, (r) => r.ms + " ms")}
      </div>
      <div class="actions-tests"><span class="muet">${tests.heure ? "Dernier essai à " + esc(tests.heure.slice(11, 16)) : "WDA, doigt, déverrouillage par code et image, en un essai de ~20 s."}</span>
        <button class="btn bleu" data-g="tester" ${pret ? occ("tester") : "disabled"}>${tourne("tester") || ic("test")}Tout tester</button>
        <button class="btn" data-g="${t.voulu ? "fermer" : "ouvrir"}" ${occ(t.voulu ? "fermer" : "ouvrir")}>${ic("marche")}${t.voulu ? "Arrêter la session" : "Démarrer la session"}</button>
      </div>`;
  }
  else if (localStorage.getItem("journalVue") !== "ferme") corps = `<div class="t">${ic("horloge")}Journal de l'iPhone<span class="droite bascule-journal"><button class="actif">En direct</button><button data-journal-vue="ferme">Ferme</button></span></div>
    ${pret ? `<div class="journal-iphone" data-garder="${esc(cle)}"></div>` : `<div class="muet">Le journal se lit quand l'iPhone est prêt.</div>`}`;
  else corps = `<div class="t">${ic("horloge")}Journal de la ferme<span class="droite bascule-journal"><button data-journal-vue="iphone">En direct</button><button class="actif">Ferme</button></span></div>
    <div class="journal selectionnable">${journal.length ? journal.map((l) => `<div><span class="h">${esc(l.heure.slice(11, 19))}</span>${esc(l.cause)}${l.suite ? ` <span class="h">(${esc(l.suite)})</span>` : ""}</div>`).join("") : `<div class="muet">Rien pour l'instant.</div>`}</div>`;
  return `${statut}
    <div class="tuiles quatre cinq">
      ${m.temperature != null ? tuile("Température", Math.round(m.temperature) + "°", m.temperature >= 40 ? "bad" : "") : tuile("Cycles", m.cycles ?? "—")}
      ${tuile("Batterie", m.batterie != null ? m.batterie + " %" : "—", m.batterie != null && m.batterie < 20 ? "bad" : "")}
      ${tuile("Santé", m.sante != null ? m.sante + " %" : "—", m.sante != null && m.sante < 80 ? "warn" : "")}
      ${tuile("Stockage libre", inf.stockage_libre_go != null ? Math.round(inf.stockage_libre_go) + " Go" : "—")}
      ${tuileSignature(t)}
    </div>${panneauForfait(t)}${panneauTunnel(t)}${panneauProxy4g(t)}
    <div class="onglets-tel">${ONGLETS_TEL.map(([k, icone, texte]) => `<button class="${k === onglet ? "actif" : ""}" data-onglet-tel="${k}">${ic(icone)}${texte.replace(" installées", `<span class="sauf-mobile"> installées</span>`)}</button>`).join("")}</div>
    <div class="corps-tel ${["outils", "tests"].includes(onglet) ? "" : "panneau"}" data-onglet="${onglet}">${corps}</div>`;
}

// ---------------------------------------------------------------- journal de l'iPhone en direct
// Le flux de `log stream` de l'iPhone (os_trace_relay), lu par la session tant que l'onglet est ouvert. Les filtres
// rapides regroupent les processus d'iOS par sujet ; le texte cherche dans le processus, le sous-système et le message.
// iOS masque lui-même le contenu privé (« <private> ») : on y voit l'activité, rarement le texte d'un SMS.
const GROUPES_JOURNAL = [
  ["tout", "Tout", null],
  ["messages", "Messages", /CommCenter|imagent|IMDPersistence|MobileSMS|identityservicesd|com\.apple\.(Messages|imessage|sms|madrid|IMCore|IMDaemon)/i],
  ["notifs", "Notifications", /usernoted|UserNotifications|apsd|bulletinboard|NotificationCenter|com\.apple\.(UserNotifications|apsd|BulletinBoard)/i],
  ["reseau", "Réseau", /wifid|wifianalyticsd|configd|nesessionmanager|NEProvider|networkd|symptomsd|CommCenter|com\.apple\.(network|wifi|NetworkExtension|telephony|CoreTelephony)/i],
  ["energie", "Énergie", /thermalmonitord|powerd|batteryintelligenced|PerfPowerServices|com\.apple\.(thermal|powerd|battery|SystemPowerManagement)/i],
  ["apps", "Apps", /runningboardd|FrontBoard|installd|com\.apple\.(runningboard|FrontBoard|installd|appstored)/i],
  ["erreurs", "Erreurs", null],
];
const journaux = {}; // clé de l'iPhone → { lignes, suivant, erreur, actif }
const filtreJournal = { groupe: "tout", texte: "", pause: false };
function ligneVisible(l) {
  const [, , niv, proc, , sous, cat, msg] = l;
  const g = GROUPES_JOURNAL.find((x) => x[0] === filtreJournal.groupe);
  if (filtreJournal.groupe === "erreurs" && niv !== "erreur" && niv !== "faute") return false;
  if (g && g[2] && !g[2].test(proc + " " + sous + " " + cat)) return false;
  const q = filtreJournal.texte.trim().toLowerCase();
  return !q || (proc + " " + sous + " " + cat + " " + msg).toLowerCase().includes(q);
}
function htmlLigneJournal(l) {
  const [, heure, niv, proc, pid, sous, cat, msg] = l;
  return `<div class="lj ${niv}" title="${esc(proc)}[${pid}]${sous ? " · " + esc(sous) + (cat ? ":" + esc(cat) : "") : ""}"><span class="h">${esc(heure.slice(0, 8))}</span><span class="p">${esc(proc)}</span>${esc(msg)}</div>`;
}
function peindreJournal(bloc, cle) {
  const j = journaux[cle] || { lignes: [] };
  if (bloc.dataset.pret !== cle) {
    bloc.dataset.pret = cle;
    bloc.innerHTML = `<div class="barre-journal">
        <div class="puces-journal">${GROUPES_JOURNAL.map(([k, n]) => `<button data-jg="${k}" class="${k === filtreJournal.groupe ? "actif" : ""}">${n}</button>`).join("")}</div>
        <input type="search" placeholder="Chercher (processus, message…)" value="${esc(filtreJournal.texte)}" spellcheck="false">
        <button class="btn petit" data-jpause>${filtreJournal.pause ? "Reprendre" : "Pause"}</button>
        <button class="btn petit" data-jcopier>Copier</button>
      </div><div class="journal selectionnable lignes-journal"></div><div class="pied-journal muet"></div>`;
    bloc.querySelector("input").addEventListener("input", (ev) => { filtreJournal.texte = ev.target.value; bloc.dataset.n = ""; peindreJournal(bloc, cle); });
    bloc.addEventListener("click", (ev) => {
      const b = ev.target.closest("button"); if (!b) return;
      if (b.dataset.jg) { filtreJournal.groupe = b.dataset.jg; bloc.querySelectorAll("[data-jg]").forEach((x) => x.classList.toggle("actif", x === b)); bloc.dataset.n = ""; peindreJournal(bloc, cle); }
      else if ("jpause" in b.dataset) { filtreJournal.pause = !filtreJournal.pause; b.textContent = filtreJournal.pause ? "Reprendre" : "Pause"; }
      else if ("jcopier" in b.dataset) {
        const txt = (journaux[cle]?.lignes || []).filter(ligneVisible).map((l) => `${l[1]} ${l[2]} ${l[3]}[${l[4]}] ${l[5]}${l[6] ? ":" + l[6] : ""} ${l[7]}`).join("\n");
        navigator.clipboard.writeText(txt).then(() => toast("Journal copié"), () => toast("Copie impossible", 5000));
      }
    });
  }
  const zone = bloc.querySelector(".lignes-journal"), pied = bloc.querySelector(".pied-journal");
  const enBas = zone.scrollHeight - zone.scrollTop - zone.clientHeight < 40;
  const dernier = j.lignes.length ? j.lignes[j.lignes.length - 1][0] : 0;
  const deja = +(bloc.dataset.n || 0);
  if (!deja) zone.innerHTML = j.lignes.filter(ligneVisible).slice(-1500).map(htmlLigneJournal).join("");
  else if (dernier > deja) {
    zone.insertAdjacentHTML("beforeend", j.lignes.filter((l) => l[0] > deja && ligneVisible(l)).map(htmlLigneJournal).join(""));
    while (zone.childElementCount > 1500) zone.firstElementChild.remove();
  }
  bloc.dataset.n = dernier || "";
  if (!deja || enBas) zone.scrollTop = zone.scrollHeight;
  if (!zone.childElementCount) zone.innerHTML = `<div class="muet">${j.erreur ? esc(j.erreur) : j.lignes.length ? "Aucune ligne pour ce filtre." : "Lecture du journal de l'iPhone…"}</div>`, bloc.dataset.n = "";
  pied.textContent = j.erreur ? j.erreur : `${j.lignes.length} lignes reçues${filtreJournal.pause ? " · en pause" : ""} · iOS masque le contenu privé (« <private> »)`;
}
let lectureJournal = false;
setInterval(async () => {
  const bloc = document.querySelector(".journal-iphone[data-garder]");
  if (!bloc || lectureJournal || document.hidden) return;
  const cle = bloc.dataset.garder, t = telephones().find((x) => x.machine + "/" + x.nom === cle);
  if (!t) return;
  const j = (journaux[cle] ||= { lignes: [], suivant: 0 });
  if (filtreJournal.pause) return peindreJournal(bloc, cle);
  lectureJournal = true;
  try {
    const r = (await invoke("outil_tel", { machine: t.machine, tel: t.nom, op: "journal", params: { depuis: j.suivant, max: 5000 } })).journal || {};
    // la session a redémarré : ses numéros repartent de 1
    if ((r.suivant || 0) < j.suivant) { j.lignes = []; bloc.dataset.n = ""; }
    j.lignes.push(...(r.lignes || []));
    if (j.lignes.length > 20000) j.lignes.splice(0, j.lignes.length - 20000);
    j.suivant = r.suivant || j.suivant;
    j.erreur = r.erreur || "";
  } catch (err) { j.erreur = /outil inconnu/.test(String(err)) ? "Journal en direct : la ferme doit être mise à jour." : String(err); }
  finally { lectureJournal = false; }
  if (bloc.isConnected) peindreJournal(bloc, cle);
}, 1000);

// ---------------------------------------------------------------- sous-pages de la fiche
const ONGLETS_TEL = [["outils", "outils", "Outils"], ["lancer", "lecture", "Lancer"], ["apps", "apps", "Apps installées"], ["tests", "test", "Tests"], ["journal", "horloge", "Journal"]];
function ongletTel() {
  const k = localStorage.getItem("ongletTel");
  return ONGLETS_TEL.some((o) => o[0] === k) ? k : "outils";
}
// ---------------------------------------------------------------- boîte à outils de la fiche
// Tout ce qui se pilote sans toucher l'écran : services d'iOS par USB (capture, apps, presse-papiers, rotation,
// position simulée, redémarrage) et la préparation par WDA.
const APPS_APPLE = [
  ["com.apple.Preferences", "Réglages"], ["com.apple.mobilesafari", "Safari"], ["com.apple.camera", "Appareil photo"],
  ["com.apple.mobileslideshow", "Photos"], ["com.apple.AppStore", "App Store"], ["com.apple.MobileSMS", "Messages"],
];
const LIEUX = [["Paris", 48.8566, 2.3522], ["Lyon", 45.764, 4.8357], ["Marseille", 43.2965, 5.3698], ["Londres", 51.5072, -0.1276], ["New York", 40.7128, -74.006]];
// Connectivité : lue par WDA (route du fork), quel que soit le mode vidéo ; rien ne s'ouvre sur l'iPhone
const RADIOS = { NRNSA: "5G (NSA)", NR: "5G", LTE: "4G", WCDMA: "3G", HSDPA: "3G+", HSUPA: "3G+", CDMA1x: "2G", CDMAEVDORev0: "3G", CDMAEVDORevA: "3G", CDMAEVDORevB: "3G", eHRPD: "3G", Edge: "2G (EDGE)", GPRS: "2G" };
function htmlConnectivite(c, t) {
  if (!c?.sansWda && (!c || c.lecture)) return `<div class="sous-outil"><p class="muet">${ic("relance", "tourne")} Lecture par WDA…</p></div>`;
  if (c.erreur && !c.sansWda) {
    return `<div class="sous-outil"><p class="bad-t">${esc(c.erreur)}</p>
      <div class="lieux"><button class="btn" data-outil="connectivite_lire">Réessayer</button></div></div>`;
  }
  const e = c.etat || {}, res = e.reseau || {}, vpn = e.vpn || {}, px = e.proxy || {}, cell = e.cellulaire || {};
  const oui = (b) => b ? "oui" : "non";
  const par = { wifi: "Wi-Fi", cellulaire: "Cellulaire", filaire: "Filaire", autre: "Tunnel", aucun: "Aucun" }[res.par] || res.par || "?";
  const radios = Object.values(cell.radios || {}).map((x) => RADIOS[x] || x);
  const proxy = [px.http && "HTTP " + px.http, px.https && "HTTPS " + px.https, px.pac && "PAC " + px.pac].filter(Boolean).join(" · ") || "aucun";
  const wifi = (e.interfaces || {}).en0 || [], ipv4 = wifi.find((a) => /^\d+\.\d+\.\d+\.\d+$/.test(a));
  const lignes = c.sansWda ? [] : [
    ["Connexion", res.etat === "connecte" ? `${par}${res.couteux ? " · facturée" : ""}${res.econome ? " · économie de données" : ""}` : res.etat === "aucun" ? "aucune" : esc(res.etat || "?")],
    ["Cellulaire", radios.length ? radios.map((x, i) => (radios.length > 1 ? `Ligne ${i + 1} : ` : "") + esc(x)).join(" · ") : "aucune ligne"],
    ["VPN", vpn.actif ? `actif${(vpn.interfaces || []).length ? ` (${esc(vpn.interfaces.join(", "))})` : ""}${vpn.tout_le_trafic ? " · tout le trafic" : ""}` : "non"],
    ["Proxy", esc(proxy)],
    ["Partage de connexion", oui(e.partage_connexion)],
    ["IP Wi-Fi", ipv4 ? esc(ipv4) : "—"],
    ["Batterie", e.batterie == null ? "?" : `${e.batterie} %${{ en_charge: " · en charge", pleine: " · pleine" }[e.charge] || ""}`],
    ["Économie d'énergie", oui(e.economie_energie)],
    ["État thermique", { normal: "normal", tiede: "tiède", chaud: "chaud", critique: "critique" }[e.thermique] || "?"],
  ];
  // en direct : une valeur qui vient de changer s'allume quelques secondes
  const maintenant = Date.now();
  c.vues ||= {};
  for (const [k, v] of lignes) {
    const vu = c.vues[k];
    if (!vu) c.vues[k] = { v, depuis: 0 };
    else if (vu.v !== v) c.vues[k] = { v, depuis: maintenant };
  }
  const neuf = (k) => maintenant - c.vues[k].depuis < 4000 ? ` class="change"` : "";
  const age = Math.max(0, Math.round((maintenant - c.quand) / 1000));
  const lu = age < 3 ? "à l'instant" : `il y a ${age} s`;
  // Agir : par le raccourci « ios-scrcpy » de l'iPhone (aucune app ne peut basculer ces réglages). Un interrupteur
  // par réglage, comme dans iOS : l'état lu par WDA quand il le dit, sinon le dernier demandé, sinon inconnu (gris).
  const lus = {
    avion: radios.length ? false : null,
    wifi: ipv4 || res.par === "wifi" ? true : null,
    donnees: res.par === "cellulaire" ? true : null,
    bluetooth: null,
    economie: e.economie_energie == null ? null : !!e.economie_energie,
    partage: e.partage_connexion == null ? null : !!e.partage_connexion,
    vpn: vpn.actif == null ? null : !!vpn.actif,
  };
  c.voulus ||= {};
  const agir = [["avion", "Mode Avion"], ["wifi", "Wi-Fi"], ["donnees", "Données cellulaires"], ["bluetooth", "Bluetooth"], ["economie", "Économie d'énergie"], ["partage", "Partage de connexion"], ["vpn", "VPN"]];
  const cmdDe = (r, on) => r === "vpn" ? (on ? "vpn-connecter" : "vpn-deconnecter") : `${r}-${on ? "oui" : "non"}`;
  const inter = (r, n) => {
    const v = lus[r] ?? c.voulus[r] ?? null;
    const occupe = c.agit && c.agit.startsWith(r === "vpn" ? "vpn-" : r + "-");
    return `<div class="ligne-agir"><span>${n}</span><button class="interrupteur${v ? " on" : ""}${v == null ? " inconnu" : ""}${occupe ? " occupe" : ""}" data-outil="raccourci" data-cmd="${cmdDe(r, !v)}" ${c.agit || rc.installe === false ? "disabled" : ""} title="${v == null ? "État pas lisible : touche pour activer" : v ? "Touche pour couper" : "Touche pour activer"}"><i></i></button></div>`;
  };
  // le raccourci lui-même : installé ou non sur cet iPhone, suivi jusqu'au bout pendant l'installation
  const rc = c.raccourci || {};
  const ligneRaccourci = rc.en_cours
    ? `<div class="ligne-agir"><span class="muet">${ic("relance", "tourne")} Installation du raccourci : l'iPhone affiche l'avancement</span></div>`
    : rc.installe
      ? `<div class="ligne-agir"><span class="ok-t">${ic("coche")} Raccourci « ios-scrcpy » installé</span><button class="mini" data-outil="raccourci_installer" data-cmd="forcer" ${c.agit ? "disabled" : ""}>Réinstaller</button></div>`
      : `<div class="ligne-agir"><span class="muet">${rc.lien === false && !machineDe(t)?.ferme?.raccourci_icloud ? "Pas de lien de raccourci sur ce serveur (Paramètres › Raccourci)" : "Raccourci pas encore sur cet iPhone"}</span><button class="mini bleu" data-outil="raccourci_installer" ${c.agit || rc.lien === false ? "disabled" : ""}>Installer le raccourci</button></div>`;
  // Wi-Fi de base de la ferme : profil posé sur l'iPhone (rejoint ce réseau tout seul)
  const wf = c.wifi || {};
  const ligneWifi = !wf.nom ? "" : wf.en_cours
    ? `<div class="ligne-agir"><span class="muet">${ic("relance", "tourne")} Wi-Fi « ${esc(wf.nom)} » : profil en cours de pose (Réglages s'ouvre)</span></div>`
    : wf.installe
      ? `<div class="ligne-agir"><span class="ok-t">${ic("coche")} Wi-Fi « ${esc(wf.nom)} » : profil installé, rejoint tout seul</span><button class="mini" data-outil="wifi_installer" data-cmd="forcer" ${c.agit ? "disabled" : ""}>Reposer</button></div>`
      : `<div class="ligne-agir"><span class="muet">Wi-Fi « ${esc(wf.nom)} » : profil pas encore posé</span><button class="mini bleu" data-outil="wifi_installer" ${c.agit ? "disabled" : ""}>Poser le profil</button></div>`;
  const actions = `<div class="agir"><div class="muet">Agir, par le raccourci « ios-scrcpy » de l'iPhone</div>
    ${agir.map(([r, n]) => inter(r, n)).join("")}
    ${ligneRaccourci}
    ${ligneWifi}
    ${ligneProxy(t, wf, c)}
    ${c.agi ? `<p class="${c.agi.ok ? "muet" : "bad-t"}">${esc(c.agi.texte)}</p>` : ""}</div>`;
  if (c.sansWda) return `<div class="sous-outil connectivite">${actions}</div>${c.sansWda}`;
  return `<div class="sous-outil connectivite"><dl>${lignes.map(([k, v]) => `<dt>${k}</dt><dd${neuf(k)}>${v}</dd>`).join("")}</dl>${actions}
    <p class="muet">${c.panne ? `<span class="bad-t">${esc(c.panne)}</span> · ` : `<span class="point-direct"></span>En direct · `}lu par WDA ${lu}, sans rien ouvrir sur l'iPhone.</p></div>`;
}
// Proxy du Wi-Fi : « hôte:port » ou une adresse .pac → ce que la ferme garde ; vide : null
function lireProxy(adresse, utilisateur = "", mdp = "") {
  adresse = adresse.trim();
  if (!adresse) return null;
  if (/^https?:\/\//i.test(adresse)) return { pac: adresse };
  const i = adresse.lastIndexOf(":");
  const hote = i > 0 ? adresse.slice(0, i) : adresse, port = i > 0 ? Number(adresse.slice(i + 1)) : 0;
  const p = { hote, port };
  if (utilisateur.trim()) p.utilisateur = utilisateur.trim();
  if (mdp) p.mdp = mdp;
  return p;
}
const proxyTexte = (p) => !p ? "" : p.aucun ? "aucun" : p.pac || `${p.hote}:${p.port}${p.utilisateur ? ` (${p.utilisateur})` : ""}`;
// Ligne « Proxy » d'un iPhone dans Connectivité : celui du serveur, le sien, ou aucun ; changé → profil reposé
function ligneProxy(t, wf, c) {
  const w = t && machineDe(t)?.ferme?.wifi;
  if (!w || !wf.nom) return "";
  const propre = w.proxys?.[t.udid], effectif = propre ? (propre.aucun ? null : propre) : w.proxy;
  const origine = propre ? (propre.aucun ? "aucun pour cet iPhone" : "propre à cet iPhone") : w.proxy ? "celui du serveur" : "aucun";
  const val = propre && !propre.aucun ? (propre.pac || `${propre.hote}:${propre.port}`) : "";
  return `<div class="ligne-agir ligne-proxy"><span class="${effectif ? "" : "muet"}">Proxy : ${effectif ? esc(proxyTexte(effectif)) : "aucun"} <small class="muet">· ${origine}</small></span></div>
    <div class="ligne-agir ligne-proxy champ"><input data-proxy-tel value="${esc(val)}" placeholder="hôte:port ou adresse .pac" spellcheck="false" autocomplete="off">
      <input data-proxy-tel-utilisateur placeholder="identifiant" value="${esc(propre?.utilisateur || "")}" autocomplete="off"><input data-proxy-tel-mdp type="password" placeholder="${propre?.mdp ? "mot de passe gardé" : "mot de passe"}" autocomplete="new-password">
      <button class="mini bleu" data-proxy-tel-ok ${c.agit ? "disabled" : ""}>Poser</button>${propre ? `<button class="mini" data-proxy-tel-serveur ${c.agit ? "disabled" : ""}>Comme le serveur</button>` : ""}${!propre?.aucun ? `<button class="mini" data-proxy-tel-aucun ${c.agit ? "disabled" : ""}>Sans proxy</button>` : ""}</div>`;
}
// Proxy changé : gardé par la ferme, puis le profil Wi-Fi reposé (un iPhone à la fois par serveur)
async function changerProxy(machine, udid, proxy, tels) {
  try { await invoke("wifi_proxy", { machine, udid: udid || null, proxy }); }
  catch (e) { return toast(String(e).replace(/^Error: /, ""), 8000); }
  await lireFlotte();
  const lances = [];
  await Promise.all(tels.filter((t) => t.etat === "prêt").map(async (t) => {
    try { await invoke("outil_tel", { machine: t.machine, tel: t.nom, op: "wifi_installer", params: { forcer: true } }); lances.push(t); } catch { /* au prochain démarrage */ }
  }));
  const nom = machinesOk().find((m) => m.machine === machine)?.ferme?.wifi?.nom || "Wi-Fi";
  if (lances.length) suivreWifi(nom, lances);
  else toast("Proxy gardé : posé au prochain démarrage des iPhones", 6000);
}
// Outil qui passe par WDA sur un iPhone pas encore signé : on dit pourquoi et où en est la signature
function htmlSansWda(t, quoi) {
  const suite = t.signature_en_cours
    ? `Apple traite son inscription : WDA sera re-signé avec lui ensuite, tout seul.${t.signature?.texte ? ` <span class="muet">(${esc(t.signature.texte)})</span>` : ""}`
    : `Signe-le : clic droit sur l'iPhone › « Signer cet iPhone (WDA)… ».`;
  return `<div class="sous-outil"><p>${quoi}, qui ne démarre pas tant que cet iPhone n'est pas signé. Le raccourci et le Wi-Fi ci-dessus marchent sans lui.</p><p class="muet">${suite}</p></div>`;
}

function blocOutils(t) {
  const cle = t.machine + "/" + t.nom, pret = t.etat === "prêt";
  const o = (etat.boites[cle] ||= { filtre: "", ouvert: false });
  const occ = (k) => etat.occupe[cle + "outil:" + k];
  const tuile = (k, icone, texte, sous = "", cls = "") =>
    `<button class="outil ${cls}" data-outil="${k}" title="${cls === "sans-wda" ? "Demande WDA : cet iPhone n'est pas encore signé" : texte}" ${pret && !occ(k) && cls !== "sans-wda" ? "" : "disabled"}><span class="ico">${occ(k) ? ic("relance", "tourne") : ic(icone)}</span><b>${texte}</b></button>`;
  const allume = etat.sombre[cle] === false;
  const groupe = (titre, items) => `<section class="groupe-outils"><h4>${titre}</h4><div class="rangee-outils">${items.join("")}</div></section>`;
  let h = `<div class="outils-tel">
    ${groupe("Écran", [
      tuile("accueil", "maison", "Accueil"),
      tuile("apps_ouvertes", "apps", "Apps ouvertes"),
      tuile("notifications", "cloche", "Notifications"),
      tuile("controle", "reglages", "Centre de contrôle"),
      tuile("recherche", "loupe", "Recherche"),
      ...(allume && !t.wda ? [tuile("deverrouiller", "ouvert", "Déverrouiller"), tuile("verrouiller", "cadenas", "Verrouiller")]
        : [allume ? tuile("verrouiller", "cadenas", "Verrouiller") : tuile("deverrouiller", "ouvert", "Déverrouiller")]),
    ])}
    ${groupe("Texte et fichiers", [
      tuile("capture", "appareil", "Capture"),
      tuile("presse_vers_mac", "copier", WEB ? "Copier sur cet appareil" : "Copier vers le Mac"),
      tuile("presse_vers_tel", "coller", "Coller sur l'iPhone"),
      tuile("taper", "crayon", "Taper un texte", "", o.panneau === "taper" ? "actif" : ""),
    ])}
    ${groupe("Appareil", [
      tuile("vol_moins", "vol_moins", "Volume −"),
      tuile("vol_plus", "vol_plus", "Volume +"),
      tuile("tourner_g", "tourner_g", "Pivoter à gauche"),
      tuile("tourner_d", "tourner_d", "Pivoter à droite"),
      tuile("position", "epingle", o.lieu ? esc(o.lieu) : "Position", "", o.panneau === "position" ? "actif" : ""),
    ])}
    ${groupe("Réseau", [
      tuile("connectivite", "antenne", "Connectivité", "", o.panneau === "connectivite" ? "actif" : ""),
    ])}
    ${groupe("Maintenance", [
      tuile("preparer", "cle_molette", "Préparer l'iPhone", "", t.signe === false ? "sans-wda" : ""),
      tuile("relancer_wda", "relance", "Relancer WDA", "", t.signe === false ? "sans-wda" : ""),
      tuile("redemarrer", "power", "Redémarrer l'iPhone", "", "danger"),
    ])}`;
  if (o.panneau === "taper") {
    h += `<form class="sous-outil form-texte" data-cle="${esc(cle)}"><div class="champ-lieu">${ic("crayon")}<input name="texte" placeholder="Texte tapé dans le champ actif de l'iPhone" autocomplete="off" spellcheck="false"></div><button class="btn bleu" type="submit">Taper</button></form>`;
  }
  if (o.panneau === "connectivite") h += htmlConnectivite(t.signe === false ? { ...(o.connect || {}), sansWda: htmlSansWda(t, "La lecture en direct passe par WDA") } : o.connect, t);
  if (o.panneau === "position") {
    h += `<div class="sous-outil"><div class="lieux">${LIEUX.map(([n, la, lo]) => `<button class="puce-o ${o.lieu === n ? "choisie" : ""}" data-lieu="${la},${lo}" data-nom="${n}">${n}</button>`).join("")}</div>
      <form class="form-lieu" data-cle="${esc(cle)}"><div class="champ-lieu">${ic("epingle")}<input name="coords" placeholder="Latitude, longitude" autocomplete="off" spellcheck="false"></div><button class="btn bleu" type="submit">Simuler</button>
      <button class="btn" type="button" data-lieu="reel" ${o.lieu ? "" : "disabled"}>Position réelle</button></form>
      <p class="muet">Gardée tant que la session tourne, oubliée au redémarrage de l'iPhone.</p></div>`;
  }
  h += `</div>`;
  return h;
}
// Apps : « lancer » = des tuiles à ouvrir d'un clic (Apple puis les installées) ; « apps » = la liste détaillée
// Logos des apps : lus une fois par SpringBoard sur un iPhone, réduits à 96 px et gardés dans ce navigateur (le même
// logo sert à tous les iPhones). Ceux qui manquent sont demandés par paquets, une fois par iPhone et par minute.
const ICONES = {};
function iconeApp(b) {
  if (!(b in ICONES)) { try { ICONES[b] = localStorage.getItem("icone:" + b) || ""; } catch { ICONES[b] = ""; } }
  return ICONES[b];
}
const iconesDemandees = {};
async function chargerIcones(t, bundles) {
  const cle = t.machine + "/" + t.nom;
  const manquent = [...new Set(bundles)].filter((b) => !iconeApp(b));
  if (!manquent.length || Date.now() - (iconesDemandees[cle] || 0) < 60000) return;
  iconesDemandees[cle] = Date.now();
  let lu;
  try { lu = (await invoke("outil_tel", { machine: t.machine, tel: t.nom, op: "icones", params: { bundles: manquent.slice(0, 60) } })).icones || {}; }
  catch { return; } // ferme pas encore à jour, ou iPhone occupé : la lettre reste
  await Promise.all(Object.entries(lu).map(([b, png]) => new Promise((ok) => {
    const img = new Image();
    img.onload = () => {
      const c = document.createElement("canvas"); c.width = c.height = 96;
      c.getContext("2d").drawImage(img, 0, 0, 96, 96);
      ICONES[b] = c.toDataURL("image/png");
      try { localStorage.setItem("icone:" + b, ICONES[b]); } catch { /* stockage plein : gardé pour la session */ }
      ok();
    };
    img.onerror = ok;
    img.src = "data:image/png;base64," + png;
  })));
  if (Object.keys(lu).length) rendre();
}
function blocApps(t, lancer) {
  const cle = t.machine + "/" + t.nom, pret = t.etat === "prêt";
  const o = (etat.boites[cle] ||= { filtre: "", ouvert: false });
  const occ = (k) => etat.occupe[cle + "outil:" + k];
  // lues seules à l'ouverture de la page (une fois par 30 s si l'iPhone ne répond pas)
  if (!o.apps && pret && !occ("apps") && Date.now() - (o.appsDemande || 0) > 30000) { o.appsDemande = Date.now(); setTimeout(() => lancerOutil(t, "apps", { discret: true }), 0); }
  const liste = o.apps || [];
  const f = o.filtre.trim().toLowerCase();
  const vues = liste.filter(([b, n]) => !f || n.toLowerCase().includes(f) || b.toLowerCase().includes(f));
  const teinte = (b) => [...b].reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 360, 7);
  // le vrai logo, lu sur l'iPhone (gardé dans ce navigateur) ; sinon la lettre, le temps de le lire
  if (o.apps && pret) chargerIcones(t, [...APPS_APPLE.map(([b]) => b), ...liste.map(([b]) => b)]);
  const pastille = (b, n) => iconeApp(b) ? `<img class="pastille-app logo" src="${iconeApp(b)}" alt="" draggable="false">`
    : `<span class="pastille-app" style="--h:${teinte(b)}">${esc((n || b).trim().charAt(0).toUpperCase())}</span>`;
  const cherche = `<div class="cherche-app">${ic("loupe")}<input data-filtre-apps="${esc(cle)}" value="${esc(o.filtre)}" placeholder="${o.apps ? `Chercher parmi ${liste.length} apps` : "Lecture des apps…"}" autocomplete="off" spellcheck="false"></div>`;
  const attente = !o.apps ? `<div class="muet attente-apps">${ic("relance", "tourne")}Lecture des apps de l'iPhone…</div>` : "";
  if (lancer) {
    const apple = APPS_APPLE.filter(([b, n]) => !f || n.toLowerCase().includes(f));
    const autres = vues.filter(([b]) => !APPS_APPLE.some(([a]) => a === b));
    const tuileApp = ([b, n]) => `<button class="tuile-app" data-app-lancer="${esc(b)}" title="Ouvrir ${esc(n || b)}" ${pret ? "" : "disabled"}>${pastille(b, n)}<span>${esc(n || b)}</span></button>`;
    return `<div class="t">${ic("lecture")}Lancer une app<span class="droite">un clic l'ouvre sur l'iPhone</span></div>${cherche}
      <div class="zone-liste"><div class="titre-apps">Apple</div><div class="grille-apps">${apple.map(tuileApp).join("")}</div>
      ${o.apps ? `<div class="titre-apps">Installées</div><div class="grille-apps">${autres.map(tuileApp).join("") || `<div class="muet">Aucune app</div>`}</div>` : attente}</div>`;
  }
  const ligne = ([b, n, v]) => `<div class="ligne-app">${pastille(b, n)}
    <span class="nom">${esc(n || b)}<small>${esc(b)}${v ? " · " + esc(v) : ""}</small></span>
    <span class="gestes-app"><button class="mini bleu" data-app-lancer="${esc(b)}" ${pret ? "" : "disabled"}>Ouvrir</button><button class="mini" data-app-fermer="${esc(b)}" ${pret ? "" : "disabled"}>Fermer</button></span></div>`;
  return `<div class="t">${ic("apps")}Apps installées<span class="droite">${o.apps ? liste.length + " apps" : ""}</span></div>${cherche}
    <div class="zone-liste liste-apps">${o.apps ? (vues.length ? vues.map(ligne).join("") : `<div class="muet">Aucune app</div>`) : attente}</div>`;
}
// Le raccourci ou le Wi-Fi de l'iPhone (quoi) : installé ou non, relu toutes les 2 s tant qu'une pose tourne
// (2 min au plus) ; rangé dans o.connect[quoi]
async function suivreEtat(t, o, quoi) {
  const drapeau = "suit_" + quoi;
  if (o[drapeau]) return;
  o[drapeau] = true;
  try {
    for (let i = 0; i < 60; i++) {
      let r;
      try { r = await invoke("outil_tel", { machine: t.machine, tel: t.nom, op: quoi + "_etat", params: {} }); }
      catch { break; } // session d'avant cette version : on garde l'affichage tel quel
      const c = o.connect || (o.connect = {});
      const avant = c[quoi]?.en_cours;
      c[quoi] = r;
      if (avant && !r.en_cours && r.dernier) c.agi = { ok: r.dernier.ok, texte: r.dernier.texte };
      if (o.panneau === "connectivite") rendre();
      if (!r.en_cours) break;
      await new Promise((f) => setTimeout(f, 2000));
    }
  } finally { o[drapeau] = false; }
}
const suivreRaccourci = (t, o) => suivreEtat(t, o, "raccourci");

async function lancerOutil(t, k, extra = {}) {
  const cle = t.machine + "/" + t.nom, o = (etat.boites[cle] ||= { filtre: "", ouvert: false });
  if (k === "position" || k === "taper" || k === "connectivite") {
    o.panneau = o.panneau === k ? null : k; rendre();
    if (o.panneau === "taper") document.querySelector(".form-texte input")?.focus();
    if (o.panneau === "connectivite" && t.signe !== false) lancerOutil(t, "connectivite_lire");
    // pas signé : pas de lecture par WDA, mais le raccourci et le Wi-Fi marchent sans lui
    else if (o.panneau === "connectivite") { o.connect ||= {}; suivreRaccourci(t, o); suivreEtat(t, o, "wifi"); }
    return;
  }
  // lecture par WDA : le résultat (ou l'erreur) s'affiche dans le panneau, pas en bulle
  // raccourci installé par la session depuis le lien iCloud de l'utilisateur (Paramètres › Raccourci)
  if (k === "wifi_installer") {
    const c = o.connect || (o.connect = {});
    try {
      await invoke("outil_tel", { machine: t.machine, tel: t.nom, op: "wifi_installer", params: extra.cmd === "forcer" ? { forcer: true } : {} });
      c.agi = null;
      c.wifi = { ...(c.wifi || {}), en_cours: true };
    } catch (err) { c.agi = { ok: false, texte: String(err).replace(/^Error: /, "") }; }
    rendre();
    suivreEtat(t, o, "wifi");
    return;
  }
  if (k === "raccourci_installer") {
    const c = o.connect || (o.connect = {});
    try {
      const r = await invoke("outil_tel", { machine: t.machine, tel: t.nom, op: "raccourci_installer", params: extra.cmd === "forcer" ? { forcer: true } : {} });
      c.agi = null;
      if (/déjà installé/.test(r.message || "")) c.agi = { ok: true, texte: r.message };
      else c.raccourci = { ...(c.raccourci || {}), en_cours: true };
    } catch (err) { c.agi = { ok: false, texte: String(err).replace(/^Error: /, "") }; }
    rendre();
    suivreRaccourci(t, o);
    return;
  }
  // un réglage basculé par le raccourci ; la relecture en direct montre l'effet
  if (k === "raccourci") {
    const c = o.connect || (o.connect = {});
    if (c.agit) return;
    c.agit = extra.cmd; c.agi = null; rendre();
    const [reglage, sens] = extra.cmd.split("-");
    try {
      await invoke("outil_tel", { machine: t.machine, tel: t.nom, op: "raccourci", params: { commande: extra.cmd } });
      (o.connect.voulus ||= {})[reglage] = sens === "oui" || sens === "connecter";
    } catch (err) { o.connect.agi = { ok: false, texte: String(err).replace(/^Error: /, "") }; }
    o.connect.agit = null; rendre();
    return;
  }
  // relue en direct (CONNECT_PAS) tant que le panneau est ouvert : les valeurs restent affichées pendant la relecture
  if (k === "connectivite_lire") {
    if (o.connect?.lecture || o.connect?.encours) return;
    const relecture = !!o.connect?.etat;
    if (relecture) o.connect.encours = true;
    else { o.connect = { lecture: true }; rendre(); }
    try {
      const r = await invoke("outil_tel", { machine: t.machine, tel: t.nom, op: "connectivite", params: {} });
      o.connect = { etat: r.etat, quand: Date.now(), vues: o.connect?.vues, agit: o.connect?.agit, agi: o.connect?.agi, voulus: o.connect?.voulus, raccourci: o.connect?.raccourci, wifi: o.connect?.wifi };
      if (!o.connect.raccourci) suivreRaccourci(t, o);
      if (!o.connect.wifi) suivreEtat(t, o, "wifi");
    } catch (err) {
      const m = String(err).replace(/^Error: /, "");
      // une relecture ratée garde les dernières valeurs, avec l'erreur en dessous
      o.connect = relecture ? { ...o.connect, encours: false, panne: m } : { erreur: m };
    }
    if (o.panneau === "connectivite") rendre();
    return;
  }
  if (k === "redemarrer" && !(await confirmer({ titre: `Redémarrer ${t.nom} ?`, texte: "L'iPhone s'éteint puis se rallume (1 à 2 min). Après un redémarrage, il faut le déverrouiller une fois à la main avant que la session reparte.", bouton: "Redémarrer", danger: true }))) return;
  if (k === "preparer" && !(await confirmer({ titre: `Préparer ${t.nom} ?`, texte: "WDA règle l'iPhone pour la ferme (verrouillage auto, luminosité, notifications…). Ça prend jusqu'à quelques minutes et l'écran bouge tout seul.", bouton: "Préparer" }))) return;
  const cleOcc = cle + "outil:" + (extra.cleOcc || k);
  if (!extra.discret) { etat.occupe[cleOcc] = true; rendre(); }
  try {
    if (k === "capture") {
      const chemin = await invoke("capture_tel", { machine: t.machine, tel: t.nom });
      if (WEB) toast("Capture téléchargée");
      else toast(`Capture enregistrée sur le Bureau`, 6000, { texte: "Afficher", faire: () => invoke("montrer_fichier", { chemin }) });
    } else if (k === "vol_moins" || k === "vol_plus" || k === "accueil" || k === "apps_ouvertes") {
      const nom = { vol_plus: "volumeUp", vol_moins: "volumeDown", accueil: "accueil", apps_ouvertes: "apps" }[k];
      await invoke("geste", { machine: t.machine, action: "bouton", tel: t.nom, nom });
    } else if (k === "verrouiller" || k === "deverrouiller" || k === "relancer_wda") {
      await invoke("geste", { machine: t.machine, action: k === "relancer_wda" ? "relancer" : k, tel: t.nom, nom: null });
      if (k !== "relancer_wda") { etat.sombre[cle] = k === "verrouiller"; relireApres(t.machine, t.nom); }
      if (k === "relancer_wda") toast("WDA relancé");
      if (k === "deverrouiller") codeManquant(t.machine);
    } else {
      const op = { tourner_g: "tourner", tourner_d: "tourner", notifications: "glisser", controle: "glisser", recherche: "glisser" }[k] || k;
      const params = { tourner_g: { sens: "gauche" }, tourner_d: { sens: "droite" }, notifications: { nom: "notifications" }, controle: { nom: "controle", bas: aBoutonHome((t.mesures || {}).modele) }, recherche: { nom: "recherche" } }[k] || extra.params || {};
      const r = await invoke("outil_tel", { machine: t.machine, tel: t.nom, op, params });
      if (k === "apps") { o.apps = r.apps || []; o.filtre = ""; }
      else if (k === "position") {}
      else if (r && r.message) toast(r.message);
      if (k === "position") { o.lieu = extra.nom || null; toast(r.message || "Position réglée"); }
    }
  } catch (err) { toast(String(err), 7000); }
  if (!extra.discret) { delete etat.occupe[cleOcc]; rendre(); }
  else if (k === "position") rendre();
}
// Étoiles filantes quand une étape de l'arrivée d'un iPhone se coche (case vue vide avant, verte maintenant)
const cochesVues = new Map();
function etoilesCoches(racine) {
  racine.querySelectorAll(".coche[data-coche]").forEach((c) => {
    const k = c.dataset.coche, ok = c.classList.contains("ok"), avant = cochesVues.get(k);
    cochesVues.set(k, ok);
    if (ok && avant === false) etoilesFilantes(c);
  });
}
function etoilesFilantes(el) {
  if (!pref("animations")) return;
  const r = el.getBoundingClientRect(), x0 = r.left + r.width / 2, y0 = r.top + r.height / 2;
  el.animate([{ transform: "scale(.5)" }, { transform: "scale(1.3)", offset: .4 }, { transform: "none" }], { duration: 520, easing: "cubic-bezier(.2,.8,.2,1)" });
  const couleurs = ["#ffffff", "#9fc0ff", "#6ee7a8", "#ffe7a3"];
  const lance = (n, opts) => { for (let i = 0; i < n; i++) {
    const e = document.createElement("i"); e.className = opts.cls;
    const a = opts.angle(i, n), d = opts.dist(), L = opts.long(), c = couleurs[Math.floor(Math.random() * couleurs.length)];
    if (opts.cls === "etoile-filante") Object.assign(e.style, { left: x0 - L + "px", top: y0 - 1 + "px", width: L + "px", background: `linear-gradient(90deg, transparent, ${c})`, boxShadow: `0 0 6px ${c}` });
    else Object.assign(e.style, { left: x0 - 2 + "px", top: y0 - 2 + "px", background: c, boxShadow: `0 0 8px ${c}` });
    document.body.appendChild(e);
    const t = (p, s) => opts.cls === "etoile-filante" ? `rotate(${a}rad) translateX(${d * p}px) scaleX(${s})` : `translate(${Math.cos(a) * d * p}px, ${Math.sin(a) * d * p}px) scale(${s})`;
    e.animate([{ transform: t(0, .1), opacity: 0 }, { transform: t(.3, 1), opacity: 1, offset: .25 }, { transform: t(1, .2), opacity: 0 }],
      { duration: opts.duree(), delay: Math.random() * 140, easing: "cubic-bezier(.15,.7,.3,1)", fill: "backwards" }).onfinish = () => e.remove();
  } };
  // une gerbe tout autour, puis deux longues traînées vers le haut à droite
  lance(10, { cls: "etoile-filante", angle: (i, n) => (i / n) * Math.PI * 2 + Math.random() * .5, dist: () => 50 + Math.random() * 60, long: () => 22 + Math.random() * 26, duree: () => 650 + Math.random() * 300 });
  lance(2, { cls: "etoile-filante", angle: () => -Math.PI / 4 + (Math.random() - .5) * .5, dist: () => 160 + Math.random() * 90, long: () => 60 + Math.random() * 30, duree: () => 1000 + Math.random() * 300 });
  lance(8, { cls: "etincelle", angle: () => Math.random() * Math.PI * 2, dist: () => 18 + Math.random() * 40, duree: () => 600 + Math.random() * 400 });
}
// Retour visuel d'un clic sans attente affichée : le bouton s'allume en bleu puis revient
function eclat(b) {
  if (!pref("animations")) return;
  b.animate([{ background: "rgba(47,107,255,.35)", borderColor: "rgba(47,107,255,.9)", transform: "scale(.95)" }, { transform: "scale(1.02)", offset: .35 }, { background: "", borderColor: "", transform: "none" }], { duration: 480, easing: "cubic-bezier(.2,.8,.2,1)" });
}
document.addEventListener("click", async (e) => {
  const b = e.target.closest("[data-outil],[data-app-lancer],[data-app-fermer],[data-lieu]");
  if (!b || b.disabled || !b.closest(".corps-tel")) return;
  e.stopPropagation();
  const t = trouverTel(etat.machine, etat.tel);
  if (!t) return;
  if (b.dataset.outil) {
    // gestes instantanés : un éclat suffit ; les longs (capture, apps, préparation…) gardent leur roue
    if (["tourner_g", "tourner_d", "vol_moins", "vol_plus", "presse_vers_mac", "presse_vers_tel", "accueil", "apps_ouvertes", "notifications", "controle", "recherche", "verrouiller", "deverrouiller"].includes(b.dataset.outil)) { eclat(b); return lancerOutil(t, b.dataset.outil, { discret: true }); }
    return lancerOutil(t, b.dataset.outil, b.dataset.cmd ? { cmd: b.dataset.cmd } : {});
  }
  if (b.dataset.appLancer) { eclat(b); return lancerOutil(t, "lancer", { discret: true, params: { bundle: b.dataset.appLancer } }); }
  if (b.dataset.appFermer) { eclat(b); return lancerOutil(t, "fermer_app", { discret: true, params: { bundle: b.dataset.appFermer } }); }
  eclat(b);
  if (b.dataset.lieu === "reel") return lancerOutil(t, "position", { discret: true, params: { effacer: true } });
  const [lat, lon] = b.dataset.lieu.split(",").map(Number);
  return lancerOutil(t, "position", { discret: true, params: { lat, lon }, nom: b.dataset.nom });
}, true);
document.addEventListener("input", (e) => {
  const champ = e.target.closest("[data-filtre-apps]");
  if (!champ) return;
  const o = etat.boites[champ.dataset.filtreApps];
  o.filtre = champ.value;
  // la liste seule est refaite (le champ garde la saisie)
  const t = trouverTel(etat.machine, etat.tel), tmp = document.createElement("div");
  tmp.innerHTML = blocApps(t, ongletTel() === "lancer");
  champ.closest(".corps-tel").querySelector(".zone-liste").replaceWith(tmp.querySelector(".zone-liste"));
});
document.addEventListener("submit", (e) => {
  const ft = e.target.closest(".form-texte");
  if (ft) {
    e.preventDefault();
    const t = trouverTel(etat.machine, etat.tel), champ = ft.querySelector("input"), texte = champ.value;
    if (!t || !texte) return;
    champ.value = ""; eclat(ft.querySelector("button"));
    return lancerOutil(t, "texte", { discret: true, params: { texte } });
  }
  const f = e.target.closest(".form-lieu");
  if (!f) return;
  e.preventDefault();
  const m = f.coords.value.trim().match(/^(-?\d+(?:\.\d+)?)\s*[,; ]\s*(-?\d+(?:\.\d+)?)$/);
  if (!m) return toast("Coordonnées attendues : latitude, longitude (ex. 48.8566, 2.3522)", 6000);
  const t = trouverTel(etat.machine, etat.tel);
  f.coords.blur();
  lancerOutil(t, "position", { discret: true, params: { lat: +m[1], lon: +m[2] }, nom: `${(+m[1]).toFixed(3)}, ${(+m[2]).toFixed(3)}` });
}, true);

// ---------------------------------------------------------------- serveurs
const formulaireServeur = () => `<form id="ajout" class="form-serveur"><div class="champs">
    <div class="champ"><label>Nom affiché</label><input name="nom" placeholder="serveur-1" required autocomplete="off"><small>Le nom dans le menu de gauche</small></div>
    <div class="champ"><label>Hôte SSH</label><input name="hote" placeholder="utilisateur@192.168.1.10" required autocomplete="off" spellcheck="false"><small>Alias de ~/.ssh/config ou utilisateur@adresse</small></div>
  </div><div class="pied-form"><span class="muet">La ferme ios-scrcpy doit déjà tourner dessus.</span><button class="btn bleu" type="submit">Vérifier et ajouter</button></div></form>`;

// Ce Mac : sa propre ferme, pour les iPhones branchés dessus (Paramètres › Serveurs et Mise en route)
function blocFermeLocale() {
  const fl = etat.fermeLocale || {}, mac = etat.flotte.find((m) => !m.hote);
  if (!etat.fermeLocale) invoke("ferme_locale_etat").then((e) => { etat.fermeLocale = e; rendre(); }).catch(() => {});
  return `<div class="panneau prefs"><div class="pref"><div><b>${ic("tel")} iPhones branchés sur ce Mac</b>
    <p>${fl.active ? (mac && mac.ok ? `Ferme de ce Mac active · ${(mac.ferme.telephones || []).length} iPhone${(mac.ferme.telephones || []).length > 1 ? "s" : ""} (« Ce Mac » dans le menu). ${fl.service ? "Ce PC est un serveur : elle tourne même sans l'app." : "Elle démarre avec l'app et s'arrête quand tu la quittes."}` : `<span class="pt info pulse"></span> Démarrage de la ferme de ce Mac…${fl.journal ? `<br><small class="muet">${esc(fl.journal)}</small>` : ""}`)
      : "Le Mac devient une machine comme les serveurs. Un iPhone branché ici est seulement montré : il n'entre dans la ferme que si tu l'ajoutes."}</p></div>
    <button class="interrupteur ${fl.active ? "on" : ""}" data-ferme-locale role="switch" aria-checked="${!!fl.active}" ${etat.occupe.fermeLocale ? "disabled" : ""}><i></i></button></div></div>`;
}
function boutonDistance(m, quoi, fait, texte, titreFait, titreAFaire) {
  const occ = etat.occupe[quoi + ":" + m.machine];
  if (fait && !occ) return `<span class="pastille ok" title="${titreFait}">${texte}</span>`;
  return `<button class="btn petit" data-${quoi}="${esc(m.machine)}" title="${titreAFaire}" ${occ ? "disabled" : ""}>${occ ? ic("relance", "tourne") : ic(quoi === "reveil" ? "power" : "globe")}${texte}</button>`;
}
function pageServeurs() {
  const serveurs = etat.flotte.filter((m) => m.hote);
  let h = `<div class="entete" data-tauri-drag-region><div data-tauri-drag-region><h1 data-tauri-drag-region>Serveurs</h1><p class="sous">L'app entre en SSH avec ta clé et parle à la ferme du serveur. Rien n'est ouvert sur internet.</p></div></div>`;
  h += blocFermeLocale();
  const nouveau = serveurs.find((m) => m.machine === etat.proposerReseau && m.ok);
  if (nouveau) h += `<div class="bandeau info">${ic("serveur")}<span>${esc(nouveau.machine)} est ajouté. Active l'allumage à distance pour pouvoir le rallumer d'ici, et Tailscale pour le joindre de partout.</span>
    <button class="btn petit" data-reseau-plus-tard="1">Plus tard</button>${nouveau.reveil ? "" : `<button class="btn petit" data-reveil="${esc(nouveau.machine)}">Allumage à distance</button>`}${nouveau.par_tailscale ? "" : `<button class="btn petit bleu" data-tailscale="${esc(nouveau.machine)}">Installer Tailscale</button>`}</div>`;
  h += `<div class="panneau"><div class="t">${ic("plus")}Ajouter un serveur</div>${WEB ? formulaireServeur() : assistantServeur()}</div>`;
  h += `<div class="panneau"><div class="t">${ic("serveur")}Tes serveurs</div><div class="lignes">` +
    (serveurs.length ? serveurs.map((m) => `<div><span class="pt ${m.ok ? "ok" : m.attente ? "info" : m.eteinte ? "off" : "bad"}"></span><b>${esc(m.machine)}</b><code>${pref("masquerIP") ? "••••••••••" : esc(m.hote)}</code>
      <span class="d">${m.ok ? `${(m.ferme.telephones || []).length} iPhones · CPU ${m.ferme.machine && m.ferme.machine.pourcent != null ? Math.round(m.ferme.machine.pourcent) + " %" : "—"}` : m.eteinte ? "éteinte" : `<span class="bad-t">${esc(m.erreur)}</span>`}</span>
      ${m.ok ? boutonDistance(m, "reveil", m.reveil, "Réveil", "Allumage à distance activé (Wake-on-LAN)", "Activer l'allumage à distance (Wake-on-LAN)") + boutonDistance(m, "tailscale", m.par_tailscale, "Tailscale", "Joint par Tailscale, de partout", "Installer Tailscale pour le joindre de partout") : ""}
      ${!m.ok && m.eteinte && m.allumable ? `<button class="btn petit bleu" data-allumer="${esc(m.machine)}">${ic("power")}Allumer</button>` : ""}
      <button class="btn" style="padding:6px 9px" data-retirer="${esc(m.machine)}" title="Retirer de l'app">${ic("corbeille")}</button></div>`).join("")
      : `<div class="vide">Aucun serveur pour l'instant.</div>`);
  return h + `</div></div>`;
}

// ---------------------------------------------------------------- raccourci « ios-scrcpy »
// Chacun crée le sien, avec son compte iCloud : l'app le signe sur ce Mac et l'ouvre dans Raccourcis, l'utilisateur
// en copie le lien iCloud (le seul qu'iOS accepte d'importer) ; rangé sur chaque ferme, dont les sessions l'installent.
const lienRaccourci = () => localStorage.getItem("raccourciIcloud") || machinesOk().map((m) => m.ferme.raccourci_icloud).find(Boolean) || "";
function panneauRaccourci() {
  const lien = lienRaccourci(), fermes = machinesOk(), avec = fermes.filter((m) => m.ferme.raccourci_icloud === lien && lien);
  const etape1 = WEB ? "" : `<div class="pref"><div><b>1. Créer ton raccourci</b><p>Il est signé avec le compte iCloud de ce Mac, puis s'ouvre dans Raccourcis : ajoute-le. Ensuite, clic droit dessus › Partager › Copier le lien iCloud.</p></div><button class="btn" data-raccourci-creer>Créer mon raccourci</button></div>`;
  return `<div class="titre-section">Raccourci « ios-scrcpy »</div><div class="panneau prefs">
    <div class="pref"><div><b>À quoi il sert</b><p>Il bascule Wi-Fi, mode Avion, données cellulaires, Bluetooth, économie d'énergie, partage de connexion et VPN sur les iPhones, sans WDA ni signature. Chacun crée le sien avec son compte iCloud : aucun lien n'est partagé avec quelqu'un d'autre.</p></div></div>
    ${etape1}
    <div class="pref"><div><b>${WEB ? "" : "2. "}Ton lien iCloud</b><p>${lien ? `Rangé sur ${avec.length}/${fermes.length} serveur${fermes.length > 1 ? "s" : ""} ; leurs iPhones l'installent depuis la fiche (Connectivité) ou le clic droit sur le serveur.` : "Colle ici le lien copié depuis Raccourcis."}</p>
      <div class="ligne-lien champ"><input data-raccourci-lien placeholder="https://www.icloud.com/shortcuts/…" value="${esc(lien)}" spellcheck="false"><button class="btn" data-raccourci-enregistrer>Enregistrer</button></div></div></div>
  </div>`;
}
// ---------------------------------------------------------------- Wi-Fi de base des iPhones
// Un profil de configuration par iPhone, posé par USB puis validé dans Réglages par la ferme (doigt HID, code) : l'iPhone
// rejoint ce réseau tout seul, à chaque fois. Le mot de passe reste sur les serveurs, jamais relu par l'app.
function panneauWifi() {
  const fermes = machinesOk(), noms = fermes.map((m) => m.ferme.wifi?.nom).filter(Boolean);
  const nom = noms[0] || "", avec = fermes.filter((m) => m.ferme.wifi?.nom === nom && nom);
  const sans = fermes.filter((m) => !("wifi" in m.ferme));
  return `<div class="titre-section">Wi-Fi des iPhones</div><div class="panneau prefs">
    <div class="pref"><div><b>Réseau rejoint tout seul</b><p>${nom ? `« ${esc(nom)} » réglé sur ${avec.length}/${fermes.length} serveur${fermes.length > 1 ? "s" : ""}. Chaque iPhone reçoit un profil Wi-Fi, validé par la ferme dans Réglages, un iPhone à la fois, signé ou non ; il rejoint ensuite ce réseau à chaque fois.` : "Chaque iPhone reçoit un profil Wi-Fi (Réglages › Général › VPN et gestion de l'appareil), validé par la ferme : il rejoint ce réseau tout seul, à chaque fois. Ni supervision ni MDM."}${sans.length ? `<br><span class="warn-t">${esc(sans.map((m) => m.machine).join(", "))} : serveur pas à jour pour le Wi-Fi.</span>` : ""}</p>
      <div class="ligne-lien champ"><input data-wifi-nom placeholder="Nom du réseau (SSID)" value="${esc(nom)}" spellcheck="false" autocomplete="off">
        <input data-wifi-mdp type="password" placeholder="${nom ? "Mot de passe (gardé sur les serveurs)" : "Mot de passe"}" autocomplete="new-password">
        <button class="btn" data-wifi-enregistrer>Enregistrer et poser</button></div></div></div>
    ${nom ? (() => {
      const px = avec.map((m) => m.ferme.wifi.proxy).find(Boolean);
      return `<div class="pref"><div><b>Proxy de ce Wi-Fi</b><p>${px ? `Proxy actuel : ${esc(proxyTexte(px))}. ` : ""}Facultatif : HTTP/HTTPS (« hôte:port », identifiant facultatif) ou une adresse de configuration automatique (.pac). Sans supervision, iOS ne prend un proxy que par réseau Wi-Fi : il passe dans le profil de « ${esc(nom)} », reposé sur chaque iPhone, un à la fois. Un iPhone peut avoir le sien (Connectivité).</p>
      <div class="ligne-lien champ"><input data-proxy-adresse placeholder="hôte:port ou adresse .pac" value="${esc(px ? (px.pac || `${px.hote}:${px.port}`) : "")}" spellcheck="false" autocomplete="off">
        <input data-proxy-utilisateur placeholder="Identifiant (facultatif)" value="${esc(px?.utilisateur || "")}" autocomplete="off">
        <input data-proxy-mdp type="password" placeholder="${px?.mdp ? "Mot de passe (gardé)" : "Mot de passe"}" autocomplete="new-password">
        <button class="btn" data-proxy-enregistrer>Enregistrer et poser</button>${px ? `<button class="btn" data-proxy-retirer>Retirer</button>` : ""}</div></div></div>`;
    })() : ""}
  </div>`;
}
async function enregistrerWifi(nom, mdp) {
  nom = nom.trim();
  let ok = 0, erreur = "";
  for (const m of machinesOk().filter((m) => "wifi" in m.ferme)) {
    try { await invoke("wifi_ferme", { machine: m.machine, nom, mdp }); ok++; } catch (e) { erreur = String(e).replace(/^Error: /, ""); }
  }
  if (!ok) return toast(erreur || "Aucun serveur à jour pour le Wi-Fi", 8000);
  if (!nom) { toast("Wi-Fi des iPhones retiré (les profils déjà posés restent sur les iPhones)", 6000); return lireFlotte(); }
  // posé tout de suite sur les iPhones prêts ; les autres le reçoivent au démarrage de leur session
  const lances = [];
  await Promise.all(telephones().filter((t) => t.etat === "prêt").map(async (t) => {
    try { await invoke("outil_tel", { machine: t.machine, tel: t.nom, op: "wifi_installer", params: { forcer: true } }); lances.push(t); } catch { /* session d'avant : au prochain démarrage */ }
  }));
  toast(`Wi-Fi « ${nom} » réglé sur ${ok} serveur${ok > 1 ? "s" : ""} · profil en cours de pose sur ${lances.length} iPhone${lances.length > 1 ? "s" : ""}`, 6000);
  if (lances.length) suivreWifi(nom, lances);
  await lireFlotte();
}

// Suivi de la pose du Wi-Fi : une ligne par iPhone, son étape du moment puis le résultat (relu toutes les 2 s)
function suivreWifi(nom, tels) {
  const cle = "wifi";
  document.querySelector(`.panneau-suivi[data-cle="${cle}"]`)?.remove();
  tels = [...tels].sort((a, b) => (a.machine + a.nom).localeCompare(b.machine + b.nom));
  const ligne = (t, i) => `<div class="etape-test suivi-actif" data-i="${i}"><span class="h">${esc(t.machine)}</span><span class="nom-etape">${esc(t.nom)}<small>lancement</small></span><span class="res">${ic("relance", "tourne")}</span></div>`;
  document.body.insertAdjacentHTML("beforeend", `<div class="panneau-tests panneau-suivi" data-cle="${cle}" role="status"><div class="tete-tests">${ic("relance", "tourne")}<b>Wi-Fi « ${esc(nom)} » · ${tels.length} iPhone${tels.length > 1 ? "s" : ""}</b><span class="chrono">0 s</span><button class="fermer-tests" title="Fermer">${ic("croix")}</button></div><div class="lignes-suivi">${tels.map(ligne).join("")}</div></div>`);
  const p = document.querySelector(`.panneau-suivi[data-cle="${cle}"]`), debut = Date.now();
  p.querySelector(".fermer-tests").onclick = () => fermerPanneauTests(p);
  const fini = new Array(tels.length).fill(null);
  const poser = (i, etatLigne, texte) => {
    const l = p.querySelector(`[data-i="${i}"]`);
    l.querySelector("small").textContent = texte;
    if (!etatLigne) return;
    l.classList.remove("suivi-actif"); l.classList.add(etatLigne);
    l.querySelector(".res").innerHTML = ic(etatLigne === "ok" ? "coche" : "croix");
  };
  const tour = async () => {
    if (!p.isConnected) return;
    p.querySelector(".chrono").textContent = Math.round((Date.now() - debut) / 1000) + " s";
    await Promise.all(tels.map(async (t, i) => {
      if (fini[i] !== null) return;
      let r;
      try { r = await invoke("outil_tel", { machine: t.machine, tel: t.nom, op: "wifi_etat", params: {} }); } catch { return; }
      if (r.en_cours) return poser(i, "", r.etape || "en cours");
      if (r.dernier) { fini[i] = r.dernier.ok; poser(i, r.dernier.ok ? "ok" : "bad", r.dernier.texte.replace(/^Wi-Fi .*? (pas posé : |: )/, "")); }
    }));
    const restants = fini.filter((x) => x === null).length;
    if (!restants || Date.now() - debut > 200000) {
      const bons = fini.filter((x) => x === true).length;
      p.querySelector(".tete-tests svg").outerHTML = ic(bons === tels.length ? "coche" : "alerte");
      p.classList.add(bons === tels.length ? "reussi" : "echec");
      p.querySelector(".tete-tests b").textContent = `Wi-Fi « ${nom} » : posé sur ${bons}/${tels.length}${restants ? ` · ${restants} sans réponse` : ""}`;
      return;
    }
    setTimeout(tour, 2000);
  };
  setTimeout(tour, 800);
}

async function enregistrerRaccourci(lien) {
  lien = lien.trim();
  let ok = 0, erreur = "";
  for (const m of machinesOk()) {
    try { await invoke("raccourci_icloud", { machine: m.machine, lien }); ok++; } catch (e) { erreur = String(e); }
  }
  if (erreur && !ok) return toast(erreur, 8000);
  if (lien) localStorage.setItem("raccourciIcloud", lien); else localStorage.removeItem("raccourciIcloud");
  toast(lien ? `Lien du raccourci rangé sur ${ok} serveur${ok > 1 ? "s" : ""}` : "Lien du raccourci retiré", 5000);
  await lireFlotte();
}
// un serveur ajouté plus tard reçoit le lien tout seul (une fois par lancement de l'app)
function pousserRaccourci() {
  const lien = localStorage.getItem("raccourciIcloud");
  if (!lien) return;
  pousserRaccourci.faits ||= {};
  for (const m of machinesOk()) {
    if (m.ferme.raccourci_icloud === lien || pousserRaccourci.faits[m.machine] || !("raccourci_icloud" in m.ferme)) continue;
    pousserRaccourci.faits[m.machine] = true;
    invoke("raccourci_icloud", { machine: m.machine, lien }).catch(() => {});
  }
}
// tous les iPhones prêts d'un serveur : chacun l'installe à part (déjà installé : rien)
async function installerRaccourciServeur(nom) {
  const tels = telephones(nom).filter((t) => t.etat === "prêt");
  let lances = 0, erreur = "";
  for (const t of tels) {
    try { await invoke("outil_tel", { machine: t.machine, tel: t.nom, op: "raccourci_installer", params: {} }); lances++; } catch (e) { erreur = String(e); }
  }
  toast(lances ? `Raccourci : installation lancée sur ${lances} iPhone${lances > 1 ? "s" : ""} de ${nom} (ceux qui l'ont déjà n'y touchent pas)` : erreur || "Aucun iPhone prêt", 8000);
}
// ---------------------------------------------------------------- compte Apple
// Ce que la ferme fait seule quand on branche un nouvel iPhone : un interrupteur par ferme et par réglage
const interrupteurFerme = (m, cle, attr, defaut = true) => { const on = defaut ? m.ferme[cle] !== false : m.ferme[cle] === true; return `<button type="button" class="interrupteur ${on ? "on" : ""}" ${attr}="${esc(m.machine)}" role="switch" aria-checked="${on}"><i></i></button>`; };
function panneauNouveaux(seule) {
  const fermes = machinesOk().filter((m) => !seule || m.machine === seule);
  if (!fermes.length) return "";
  // une ferme : l'interrupteur à droite ; plusieurs : une pastille par machine sous le texte
  const ligne = (titre, texte, cle, attr, defaut = true) => `<div class="pref"><div><b>${titre}</b><p>${texte}</p>${fermes.length > 1 ? `<div class="puces-machines">${fermes.map((m) => `<span class="puce-machine">${esc(m.machine)}${interrupteurFerme(m, cle, attr, defaut)}</span>`).join("")}</div>` : ""}</div>${fermes.length === 1 ? interrupteurFerme(fermes[0], cle, attr, defaut) : ""}</div>`;
  return `<div class="titre-section">Quand un nouvel iPhone est branché</div><div class="panneau prefs">
    ${ligne("Activer le mode développeur", "À distance : l'iPhone redémarre, puis il suffit de confirmer « Activer ». Seulement sur un iPhone sans code ; sinon l'option apparaît dans Réglages.", "mode_dev_auto", "data-mode-dev-auto")}
    ${ligne("Signer automatiquement", tactile ? "Inscrit au compte Apple et WDA signé d'office. Coupé : appui long sur l'iPhone › « Signer cet iPhone (WDA)… »." : "Inscrit au compte Apple et WDA signé d'office. Coupé : clic droit sur l'iPhone › « Signer cet iPhone (WDA)… ».", "signer_auto", "data-signer-auto")}</div>
    <div class="titre-section">Quand WDA change sur le serveur</div><div class="panneau prefs">
    ${ligne("Mettre à jour WDA sur les iPhones", tactile ? "Remplacé sur chaque iPhone à son prochain lancement de WDA. Coupé : l'ancien reste ; appui long sur l'iPhone › « Mettre à jour WDA »." : "Remplacé sur chaque iPhone à son prochain lancement de WDA. Coupé : l'ancien reste ; clic droit sur l'iPhone › « Mettre à jour WDA ».", "wda_maj_auto", "data-wda-maj-auto")}</div>
    <div class="titre-section">Quand un iPhone est débranché</div><div class="panneau prefs">
    ${ligne("Le retirer automatiquement", "Après 10 min hors de l'USB, la ferme l'oublie (rien n'est effacé sur l'iPhone). Les 10 min laissent passer un redémarrage. Rebranché, il revient comme un nouvel iPhone. Sinon : clic droit sur la machine › « Retirer les iPhones débranchés ».", "oublier_debranches", "data-oublier-debranches", false)}</div>`;
}
function pageApple() {
  let h = `<div class="entete" data-tauri-drag-region><div data-tauri-drag-region><h1 data-tauri-drag-region>Compte Apple</h1><p class="sous">Compte développeur : iPhones inscrits, certificats et profils de signature.</p></div></div>`;
  h += blocIdentifiantApple();
  h += panneauNouveaux();
  if (etat.appleErreur) return h + (etat.aid?.etat?.connecte ? "" : `<div class="bandeau warn">${ic("cle")}<span>Ou avec une clé d'API App Store Connect : ${esc(etat.appleErreur)}</span><a class="voir" data-vue="assistant" data-etape="1">Configurer</a></div>`);
  const a = etat.apple;
  if (!a) return h + `<div class="vide">Lecture du compte Apple…</div>`;
  const encours = a.autres.filter((x) => x.etat === "PROCESSING").length;
  const occupe = (id) => etat.occupe["apple" + id];
  h += `<div class="tuiles">
    <div class="tuile"><div class="l">iPhones inscrits cette année</div><div class="v">${a.inscrits}<small> / ${a.limite}</small></div><div class="jauge"><i style="width:${Math.round((a.inscrits / a.limite) * 100)}%;${a.inscrits >= 90 ? "background:var(--warn)" : ""}"></i></div></div>
    <div class="tuile"><div class="l">Actifs</div><div class="v ok">${a.actifs}</div></div>
    <div class="tuile"><div class="l">Apple les traite</div><div class="v ${encours ? "warn" : ""}">${encours}</div></div>
    <div class="tuile"><div class="l">Équipe</div><div class="v" style="font-size:19px;padding-top:6px">${esc(a.equipe || "—")}</div></div></div>`;
  if (!a.signature_scx) h += `<div class="bandeau warn">${ic("cle")}<span>ios-scrcpy n'a pas de certificat de signature sur ce poste.</span><a class="voir" data-creer-certificat>Le créer</a></div>`;
  if (a.inscrits >= 90) h += `<div class="bandeau warn">${ic("alerte")}<span>Plus que ${a.limite - a.inscrits} place(s) cette année : Apple limite à ${a.limite} iPhones par compte.</span></div>`;
  const bouton = (action, id, texte, rouge) => `<button class="btn petit ${rouge ? "danger" : ""}" data-apple="${action}" data-id="${esc(id)}" ${occupe(id) ? "disabled" : ""}>${occupe(id) ? ic("relance", "tourne") : ""}${texte}</button>`;
  // Certificats
  h += `<div class="panneau"><div class="t">${ic("cle")}Certificats de développement<span class="droite">${a.certificats.length}</span></div><div class="lignes">` +
    a.certificats.map((c) => `<div><span>${esc(c.nom)}</span>${c.id === a.certificat_local ? `<span class="pastille info">ios-scrcpy</span>` : ""}
      <span class="d">expire le ${esc(new Date(c.expire).toLocaleDateString("fr-FR"))}</span>${bouton("revoquer_certificat", c.id, "Révoquer", true)}</div>`).join("") + `</div></div>`;
  // Profils
  h += `<div class="panneau"><div class="t">${ic("fichier")}Profils<span class="droite">${a.profils.length}</span></div><div class="lignes">` +
    a.profils.map((p) => `<div><span>${esc(p.nom)}</span>${p.nom.startsWith("scx WDA") ? `<span class="pastille info">WDA</span>` : ""}
      <span class="d">expire le ${esc(new Date(p.expire).toLocaleDateString("fr-FR"))}</span><span class="pastille ${p.etat === "ACTIVE" ? "ok" : "bad"}">${p.etat === "ACTIVE" ? "actif" : esc(p.etat)}</span>
      ${bouton("supprimer_profil", p.id, "Supprimer", true)}</div>`).join("") + `</div></div>`;
  // iPhones
  const etatsApple = { ENABLED: ["ok", "actif"], DISABLED: ["neutre", "désactivé"], PROCESSING: ["warn", "Apple le traite"] };
  const tous = [...(a.appareils || [])].sort((x, y) => x.nom.localeCompare(y.nom, "fr"));
  h += `<div class="panneau"><div class="t">${ic("tel")}iPhones du compte<span class="droite">${tous.length}</span></div><div class="lignes">` +
    tous.map((x) => { const [c, l] = etatsApple[x.etat] || ["bad", x.etat]; return `<div><b>${esc(x.nom)}</b><span class="muet selectionnable udid">${esc(x.udid)}</span>
      <span class="d">ajouté le ${esc(new Date(x.ajoute).toLocaleDateString("fr-FR"))}</span><span class="pastille ${c}">${l}</span>
      ${x.etat === "ENABLED" ? bouton("desactiver", x.id, "Désactiver") : x.etat === "DISABLED" ? bouton("activer", x.id, "Réactiver") : ""}</div>`; }).join("") + `</div></div>`;
  return h;
}

// ---------------------------------------------------------------- forfaits
// La consommation des lignes, lue chez l'opérateur (Free Mobile, Auchan Telecom) quand on le demande. L'app relie
// chaque compte à son iPhone par sa puce (ICCID) ou son numéro ; sinon on le choisit dans la liste.
const OPERATEURS = { free: "Free Mobile", auchan: "Auchan Telecom" };
const AIDE_LOGIN = { free: "8 chiffres", auchan: "Adresse e-mail" };
const forfaits = () => etat.forfaits || [];
const goForfait = (v) => `${v.toLocaleString("fr-FR", { maximumFractionDigits: 2 })} Go`;
function dateForfait(v) {
  if (v == null || v === "") return "";
  const d = new Date(v);
  return isNaN(d) ? String(v) : d.toLocaleDateString("fr-FR", { day: "numeric", month: "long" });
}
async function lireForfaits() {
  if (WEB) return;
  try { etat.forfaits = await invoke("forfaits"); } catch (e) { toast(String(e), 7000); }
  rendre();
}
function garderForfait(f) {
  const i = forfaits().findIndex((x) => x.id === f.id);
  etat.forfaits = i < 0 ? [...forfaits(), f] : forfaits().map((x, j) => (j === i ? f : x));
}
// Puce et numéro de chaque iPhone prêt (lus par sa session, gardés tant que l'app est ouverte)
async function pucesFlotte() {
  const puces = await Promise.all(telephones().filter((t) => t.etat === "prêt").map(async (t) => {
    const cle = t.machine + "/" + t.nom;
    let i = etat.infos[cle]?.infos;
    if (!i) try { i = (etat.infos[cle] = await invoke("infos", { machine: t.machine, tel: t.nom })).infos; } catch (e) { /* session occupée */ }
    return i && (i.telephone || i.iccid) ? { udid: t.udid, numero: i.telephone || null, iccid: i.iccid || null } : null;
  }));
  return puces.filter(Boolean);
}
// Une demande à l'opérateur : lecture, ajout ou code reçu par SMS
async function demanderForfait(cle, commande, params) {
  if (etat.occupe["forfait:" + cle]) return null;
  etat.occupe["forfait:" + cle] = true; rendre();
  let f = null;
  try {
    f = await invoke(commande, { ...params, puces: await pucesFlotte() });
    garderForfait(f);
    if (f.code) toast("Free Mobile vient d'envoyer un code par SMS sur cette ligne", 6000);
  } catch (e) { toast(String(e), 7000); }
  delete etat.occupe["forfait:" + cle]; rendre();
  return f;
}
const iphoneForfait = (f) => (f.udid ? telephones().find((t) => cleDe(t.udid) === cleDe(f.udid)) : null);
function detailForfait(f) {
  const c = f.conso;
  if (!c) return "Pas encore lu";
  const zero = dateForfait(c.remise_a_zero), prel = dateForfait(c.prelevement);
  return [zero && `Remise à zéro : ${esc(zero)}`, c.facture != null && `Facture : ${c.facture.toLocaleString("fr-FR", { style: "currency", currency: "EUR" })}`,
    prel && `Prélèvement : ${esc(prel)}`, `Lu le ${new Date(c.lu).toLocaleString("fr-FR", { day: "numeric", month: "long", hour: "2-digit", minute: "2-digit" })}`]
    .filter(Boolean).map((x) => `<span>${x}</span>`).join(" · ");
}
function consoForfait(f) {
  const c = f.conso;
  if (c?.utilise_go == null) return `<b class="go-forfait">—</b>`;
  const pct = c.total_go ? Math.min(100, Math.round((100 * c.utilise_go) / c.total_go)) : null;
  return `<b class="go-forfait">${goForfait(c.utilise_go)}${c.total_go ? `<small> / ${goForfait(c.total_go)}</small>` : ""}</b>
    ${pct === null ? "" : `<div class="jauge"><i style="width:${pct}%;${pct >= 90 ? "background:var(--bad)" : pct >= 75 ? "background:var(--warn)" : ""}"></i></div>`}`;
}
function boutonForfait(f) {
  const occ = etat.occupe["forfait:" + f.id];
  return `<button class="btn" data-forfait-lire="${esc(f.id)}" ${occ ? "disabled" : ""}>${ic("relance", occ ? "tourne" : "")}Actualiser</button>`;
}
const codeForfait = (f) => (f.code ? `<form class="ligne-code code-forfait" data-id="${esc(f.id)}"><input name="code" inputmode="numeric" autocomplete="off" placeholder="Code reçu par SMS"><button class="btn bleu" type="submit" ${etat.occupe["forfait:" + f.id] ? "disabled" : ""}>Valider</button></form>` : "");
// Sur la fiche d'un iPhone relié
function panneauForfait(t) {
  return forfaits().filter((f) => f.udid && cleDe(f.udid) === cleDe(t.udid)).map((f) => `<div class="panneau forfait"><div class="tete-forfait"><div><small>${ic("antenne")}${OPERATEURS[f.operateur]}</small>${consoForfait(f)}</div>${boutonForfait(f)}</div>
    <p class="detail-forfait">${detailForfait(f)}</p>${codeForfait(f)}</div>`).join("");
}
// Tunnel : tout le Wi-Fi de l'iPhone sort par un proxy, ou ne sort pas. En 4G, l'iPhone sort par sa puce.
function panneauTunnel(t) {
  const p = t.tunnel;
  if (p === undefined) return ""; // ferme pas à jour
  const cle = `tunnel:${t.machine}/${t.nom}`, occ = etat.occupe[cle] || p?.en_cours, saisie = etat.saisieTunnel === cle;
  const titre = `<small>${ic("bouclier")}Proxy en Wi-Fi</small>`;
  const champs = `<form class="form-serveur" data-tunnel-form><div class="champs champs-tunnel">
      <div class="champ"><label>Hôte et port</label><input name="adresse" required autocomplete="off" spellcheck="false" autocapitalize="off" placeholder="hôte:port" value="${p?.hote ? esc(`${p.hote}:${p.port}`) : ""}"></div>
      <div class="champ"><label>Nom d'utilisateur</label><input name="utilisateur" autocomplete="off" spellcheck="false" autocapitalize="off" value="${esc(p?.utilisateur || "")}"></div>
      <div class="champ"><label>Mot de passe</label><input name="mdp" type="password" autocomplete="new-password" placeholder="${p?.hote ? "gardé" : ""}"></div>
    </div><div class="pied-form"><span class="muet">La première fois, l'iPhone s'ouvre pour autoriser le VPN.</span><button class="btn" type="button" data-tunnel="annuler">Annuler</button><button class="btn bleu" type="submit">Enregistrer</button></div></form>`;
  if (!p) return `<div class="panneau forfait proxy4g"><div class="tete-forfait"><div>${titre}${saisie ? "" : `<p class="detail-forfait">Tout le Wi-Fi de cet iPhone sort par un proxy. En 4G, il sort par sa puce.</p>`}</div>${saisie ? "" : `<button class="btn" data-tunnel="saisir">Régler</button>`}</div>${saisie ? champs : ""}</div>`;
  const vu = p.ip && p.ip_vue ? new Date(p.ip_vue * 1000).toLocaleTimeString("fr-FR", { hour: "2-digit", minute: "2-digit" }) : "";
  const mal = p.erreur || p.souci;
  return `<div class="panneau forfait proxy4g"><div class="tete-forfait"><div>${titre}<b class="go-forfait" data-brut>${p.actif && p.ip ? esc(p.ip) : "—"}</b></div>${p.en_cours ? `<span class="muet">${ic("relance", "tourne")}${esc(p.en_cours)}</span>` : ""}</div>
    ${p.hote ? `<p class="detail-forfait"><span data-brut>${esc(`${p.hote}:${p.port}`)}</span>${p.actif ? ` · <span>${octetsProxy(p.recus || 0)} reçus</span> · <span>${octetsProxy(p.envoyes || 0)} envoyés</span>` : ""}${vu ? ` · <span>adresse vue à ${vu}</span>` : ""}</p>` : ""}
    ${mal && !p.en_cours ? `<p class="detail-forfait warn">${esc(mal)}</p>` : ""}
    ${saisie ? champs : `<div class="actions-proxy"><button class="btn" data-tunnel="saisir" ${occ ? "disabled" : ""}>Changer</button><button class="btn" data-tunnel="verifier" ${occ ? "disabled" : ""}>${ic("relance", occ ? "tourne" : "")}Vérifier</button>${p.maj ? `<button class="btn" data-tunnel="maj" ${occ ? "disabled" : ""}>Mettre à jour</button>` : ""}<button class="btn" data-tunnel="retirer" ${occ ? "disabled" : ""}>Retirer</button></div>`}</div>`;
}
async function agirTunnel(t, demande) {
  const cle = `tunnel:${t.machine}/${t.nom}`;
  etat.occupe[cle] = true; rendre();
  try { await invoke("tunnel", { machine: t.machine, tel: t.nom, ...demande }); } catch (err) { toast(String(err), 7000); }
  delete etat.occupe[cle];
  await lireFlotte(); rendre();
}
document.addEventListener("click", async (e) => {
  const b = e.target.closest("[data-tunnel]"), t = b && !b.disabled && trouverTel(etat.machine, etat.tel);
  if (!t) return;
  const quoi = b.dataset.tunnel;
  if (quoi === "saisir" || quoi === "annuler") {
    document.activeElement?.blur();
    etat.saisieTunnel = quoi === "saisir" ? `tunnel:${t.machine}/${t.nom}` : null;
    return rendre();
  }
  if (quoi === "retirer" && !(await confirmer({ titre: "Retirer le proxy ?", texte: "L'iPhone sortira directement par la connexion du Wi-Fi.", bouton: "Retirer", danger: true }))) return;
  if (quoi === "maj" && !(await confirmer({ titre: "Mettre à jour le tunnel ?", texte: "L'iPhone s'ouvre, et sort sans proxy le temps du changement : quelques secondes, parfois plus d'une minute.", bouton: "Mettre à jour" }))) return;
  agirTunnel(t, { [quoi]: true });
});
document.addEventListener("submit", (e) => {
  if (!e.target.matches("[data-tunnel-form]")) return;
  e.preventDefault();
  const t = trouverTel(etat.machine, etat.tel), f = new FormData(e.target);
  // « hôte:port:identifiant:mot de passe », tel que les vendeurs le donnent, se colle d'un coup
  const [hote, port, u, ...m] = String(f.get("adresse")).trim().replace(/^https?:\/\//, "").split(":");
  if (!t || !hote || !/^\d+$/.test(port || "")) return toast("Écris l'adresse comme ceci : hôte:port", 5000);
  const proxy = { hote, port: +port, utilisateur: u || String(f.get("utilisateur")).trim() }, mdp = m.join(":") || f.get("mdp");
  if (mdp) proxy.mdp = mdp; // vide : la ferme garde l'ancien
  etat.saisieTunnel = null; document.activeElement?.blur();
  agirTunnel(t, { proxy });
});
// Proxy 4G : sortir sur internet par la puce de l'iPhone (la ferme le tient ouvert, avec ou sans WDA)
const octetsProxy = (n) => n >= 1e9 ? `${(n / 1e9).toLocaleString("fr-FR", { maximumFractionDigits: 2 })} Go` : n >= 1e6 ? `${(n / 1e6).toLocaleString("fr-FR", { maximumFractionDigits: 1 })} Mo` : `${Math.round(n / 1e3)} Ko`;
function panneauProxy4g(t) {
  const p = t.proxy_4g;
  if (p === undefined) return ""; // ferme pas à jour
  const cle = `proxy:${t.machine}/${t.nom}`, occ = etat.occupe[cle];
  const bouton = `<button class="interrupteur ${p ? "on" : ""}" data-proxy4g="${p ? "fermer" : "ouvrir"}" role="switch" aria-checked="${!!p}" aria-label="Proxy 4G" ${occ ? "disabled" : ""}><i></i></button>`;
  const titre = `<small>${ic("globe")}Proxy 4G</small>`;
  if (!p) return `<div class="panneau forfait proxy4g"><div class="tete-forfait"><div>${titre}<p class="detail-forfait">Sortir sur internet par la 4G de cet iPhone, depuis un navigateur ou un logiciel.</p></div>${bouton}</div></div>`;
  return `<div class="panneau forfait proxy4g"><div class="tete-forfait"><div>${titre}<b class="go-forfait" data-brut>${p.ip ? esc(p.ip) : "—"}</b></div>${bouton}</div>
    <p class="detail-forfait"><span>Port ${p.port}</span> · <span>${octetsProxy(p.recus)} reçus</span> · <span>${octetsProxy(p.envoyes)} envoyés</span>${p.ouvertes ? ` · <span>${p.ouvertes} en cours</span>` : ""}</p>
    ${p.erreur ? `<p class="detail-forfait warn">${esc(p.erreur)}</p>` : ""}
    <div class="actions-proxy"><button class="btn bleu" data-proxy4g="socks5">${ic("copier")}Copier SOCKS5</button><button class="btn" data-proxy4g="http">${ic("copier")}Copier HTTP</button><button class="btn" data-proxy4g="verifier" ${occ ? "disabled" : ""}>${ic("relance", occ ? "tourne" : "")}Vérifier</button></div></div>`;
}
document.addEventListener("click", async (e) => {
  const b = e.target.closest("[data-proxy4g]"), t = b && !b.disabled && trouverTel(etat.machine, etat.tel);
  if (!t) return;
  const quoi = b.dataset.proxy4g, cle = `proxy:${t.machine}/${t.nom}`, appel = (o) => invoke("proxy_4g", { machine: t.machine, tel: t.nom, ...o });
  if (quoi === "socks5" || quoi === "http") {
    try {
      const p = (await appel({})).proxy_4g;
      await navigator.clipboard.writeText(`${quoi}://${p.utilisateur}:${p.mdp}@${p.hote}:${p.port}`);
      toast("Proxy copié (il contient son mot de passe)");
    } catch (err) { toast(String(err), 6000); }
    return;
  }
  etat.occupe[cle] = true; rendre();
  try {
    if (quoi !== "verifier") await appel({ actif: quoi === "ouvrir" });
    if (quoi !== "fermer") { await lireFlotte(); rendre(); await appel({ verifier: true }); }
  } catch (err) { toast(String(err), 7000); }
  delete etat.occupe[cle];
  await lireFlotte(); rendre();
});
function ongletForfaits() {
  if (!etat.forfaits) return `<div class="vide">Lecture des forfaits…</div>`;
  const occ = etat.occupe["forfait:ajout"], operateur = etat.operateurAjout || "free";
  let h = `<p class="sous intro">La consommation de chaque ligne, lue chez l'opérateur quand tu le demandes.</p>`;
  if (forfaits().length > 1) h += `<div class="actions-forfaits"><button class="btn" data-forfaits-tous ${etat.occupe.forfaitsTous ? "disabled" : ""}>${ic("relance", etat.occupe.forfaitsTous ? "tourne" : "")}Tout actualiser</button></div>`;
  for (const f of forfaits()) {
    const t = iphoneForfait(f);
    h += `<div class="panneau forfait"><div class="tete-forfait"><div><small>${ic("antenne")}${OPERATEURS[f.operateur]} · <span data-brut>${esc(f.login)}</span></small>${consoForfait(f)}</div>
      <button class="liste" data-deroulant="forfait" data-id="${esc(f.id)}">${ic("tel")}<span>${t ? esc(t.nom) : f.udid ? "iPhone débranché" : "Choisir l'iPhone"}</span>${ic("chevron")}</button>
      ${boutonForfait(f)}<button class="btn retirer-forfait" data-forfait-retirer="${esc(f.id)}" title="Retirer" aria-label="Retirer">${ic("corbeille")}</button></div>
      <p class="detail-forfait">${detailForfait(f)}</p>${codeForfait(f)}</div>`;
  }
  return h + `<div class="panneau"><div class="t">${ic("plus")}Ajouter une ligne</div><form id="forfait" class="form-serveur"><div class="champs champs-forfait">
      <div class="champ"><label>Opérateur</label><select name="operateur">${Object.entries(OPERATEURS).map(([k, l]) => `<option value="${k}" ${k === operateur ? "selected" : ""}>${l}</option>`).join("")}</select></div>
      <div class="champ"><label>Identifiant</label><input name="login" required autocomplete="off" spellcheck="false" autocapitalize="off" placeholder="${AIDE_LOGIN[operateur]}"></div>
      <div class="champ"><label>Mot de passe</label><input name="mdp" type="password" required autocomplete="off"></div>
    </div><div class="pied-form"><span class="muet">${ic("cadenas")}Gardé sur cet ordinateur, lisible par ton seul compte.</span><button class="btn bleu" type="submit" ${occ ? "disabled" : ""}>${occ ? ic("relance", "tourne") : ""}Ajouter</button></div></form></div>`;
}
document.addEventListener("change", (e) => {
  if (e.target.name !== "operateur" || e.target.form?.id !== "forfait") return;
  etat.operateurAjout = e.target.value; // gardé d'un rendu à l'autre ; la liste a le focus, donc l'aide change ici
  e.target.form.login.placeholder = window.tr ? tr(AIDE_LOGIN[e.target.value]) : AIDE_LOGIN[e.target.value];
});
function choisirIphoneForfait(der) {
  const f = forfaits().find((x) => x.id === der.dataset.id);
  if (!f) return;
  const choix = [["", "Automatique", "Par la puce ou le numéro", false], ...telephones().map((t) => [t.udid, t.nom, t.machine, false])];
  return ouvrirDeroulant(der, choix, iphoneForfait(f)?.udid || "", async (udid) => {
    try { garderForfait({ ...(await invoke("forfait_relier", { id: f.id, udid })), code: f.code }); } catch (e) { toast(String(e), 6000); }
    rendre();
  }, "tel");
}
document.addEventListener("click", async (e) => {
  const b = e.target.closest("[data-forfait-lire],[data-forfait-retirer],[data-forfaits-tous]");
  if (!b || b.disabled) return;
  if (b.dataset.forfaitLire) return demanderForfait(b.dataset.forfaitLire, "forfait_lire", { id: b.dataset.forfaitLire });
  if (b.dataset.forfaitRetirer) {
    const id = b.dataset.forfaitRetirer, f = forfaits().find((x) => x.id === id);
    if (!f || !(await confirmer({ titre: "Retirer cette ligne ?", texte: "L'identifiant et le mot de passe sont effacés de cet ordinateur. Rien ne change chez l'opérateur.", bouton: "Retirer", danger: true }))) return;
    try { await invoke("forfait_retirer", { id }); etat.forfaits = forfaits().filter((x) => x.id !== id); } catch (err) { toast(String(err), 6000); }
    return rendre();
  }
  etat.occupe.forfaitsTous = true; rendre();
  for (const f of forfaits()) await demanderForfait(f.id, "forfait_lire", { id: f.id }); // une ligne à la fois
  delete etat.occupe.forfaitsTous; rendre();
});
document.addEventListener("submit", async (e) => {
  const code = e.target.closest(".code-forfait");
  if (e.target.id !== "forfait" && !code) return;
  e.preventDefault(); e.stopImmediatePropagation();
  const v = Object.fromEntries(new FormData(e.target));
  if (code) return v.code.trim() && demanderForfait(code.dataset.id, "forfait_code", { id: code.dataset.id, code: v.code });
  const f = await demanderForfait("ajout", "forfait_ajouter", v);
  if (!f) return; // refusé : la saisie reste
  document.getElementById("forfait")?.reset();
  const t = iphoneForfait(f);
  if (!f.code) toast(t ? `Ligne ajoutée et reliée à ${t.nom}` : "Ligne ajoutée : choisis son iPhone dans la liste", 6000);
}, true);

// ---------------------------------------------------------------- codes
function blocCodes() {
  const avecFichier = machinesOk().filter((m) => m.ferme.fichier_code || !m.hote);
  let h = `<div class="panneau"><div class="lignes">` + (machinesOk().length ? machinesOk().map((m) => `<div><span class="pt ${m.ferme.code ? "ok" : "warn"}"></span><b>${esc(m.machine)}</b>
    <span class="d">${m.ferme.code ? "code enregistré" : m.ferme.fichier_code ? "pas encore de code" : "aucun fichier de code dans ferme.json"}</span>
    <span class="pastille ${m.ferme.code ? "ok" : "warn"}">${m.ferme.code ? "prêt" : "à faire"}</span></div>`).join("") : `<div class="vide">Aucune machine joignable.</div>`) + `</div></div>`;
  // Sur une ligne : machine, code, bouton
  if (avecFichier.length) h += `<div class="panneau"><div class="t">${ic("cadenas")}Enregistrer le code commun</div><form id="code" class="ligne-code">
      <div class="choix">${avecFichier.map((m, i) => `<label class="puce"><input type="radio" name="machine" value="${esc(m.machine)}" ${i === 0 ? "checked" : ""}><span>${esc(m.machine)}</span></label>`).join("")}</div>
      <input name="code" type="password" inputmode="numeric" autocomplete="off" placeholder="Code des iPhones">
      <button class="btn bleu" type="submit">${avecFichier.every((m) => m.ferme.code) ? "Remplacer le code" : "Enregistrer"}</button></form></div>`;
  return h;
}
function pageCodes() {
  return `<div class="entete" data-tauri-drag-region><div data-tauri-drag-region><h1 data-tauri-drag-region>Codes des iPhones</h1><p class="sous">Le code commun de la flotte, pour déverrouiller quand tu regardes. Rangé sur chaque machine, lisible par son seul compte, jamais affiché.</p></div></div>` + blocCodes();
}

// ---------------------------------------------------------------- mise en route
const ETAPES_ASSISTANT = ["Outils installés", "Compte Apple (facultatif)", "Serveurs", "Codes des iPhones", "Vérification"];
// Compte développeur facultatif : il ne sert qu'à WDA ; sans lui l'image passe par CoreDevice
const appleOk = () => { const o = etat.outils || {}; return !!((o.apple || !!etat.aid.etat?.equipe) && o.signature); };
const applePassee = () => !appleOk() && localStorage.getItem("scx-apple-passee") === "1";
function faitsAssistant() {
  const o = etat.outils || {};
  return [o.ssh && (!etat.fermeLocale?.active || outilsLocauxOk(o)), appleOk() || applePassee(), (o.serveurs || 0) > 0 || !!etat.fermeLocale?.active, machinesOk().some((m) => m.ferme.code),
    Object.keys(etat.tests).length > 0 || telephones().some((t) => t.etat === "prêt" || (t.dernier_test && t.dernier_test.image && t.dernier_test.image.ok))];
}
function pageAssistant() {
  const o = etat.outils || {};
  const faits = faitsAssistant();
  const n = faits.filter(Boolean).length, total = ETAPES_ASSISTANT.length;
  const bilan = etat.etape < 0;
  let h = `<div class="assistant"><div class="etapes"><h3>Mise en route</h3><div class="avance"><div class="jauge"><i style="width:${(n / total) * 100}%"></i></div><span>${n} sur ${total} faites</span></div>`;
  ETAPES_ASSISTANT.forEach((e, i) => {
    const passee = i === 1 && applePassee();
    h += `<a data-etape="${i}" class="${i === etat.etape ? "actif" : faits[i] ? "fait" : ""}"><span class="num ${passee ? "passee" : faits[i] ? "ok" : i === etat.etape ? "actif" : ""}">${passee ? "–" : faits[i] ? ic("coche") : i + 1}</span>${e}</a>`;
  });
  h += `<div class="note-bas">${ic("cadenas")}Tout reste chez toi</div></div><div class="contenu">`;
  if (bilan) {
    h += n === total
      ? `<div class="bilan">${ic("coche")}<h2>Tout est prêt</h2><p>Ta flotte est configurée. Un nouvel iPhone branché sur un serveur entrera seul dans la ferme : il te suffira de toucher « Se fier ».</p><button class="btn prim" data-vue="flotte">Voir la flotte</button></div>`
      : `<div class="bilan a-faire"><h2>Il reste ${total - n} étape${total - n > 1 ? "s" : ""}</h2><p>Clique sur une étape à gauche, ou reprends à la première qui manque.</p><button class="btn prim" data-etape="${faits.findIndex((f) => !f)}">Reprendre</button></div>`;
    return h + `</div></div>`;
  }
  h += `<div class="defile-assistant"><div class="pas">Étape ${etat.etape + 1} sur ${total}${etat.etape === 1 && applePassee() ? ` · <span class="passee-t">passée</span>` : faits[etat.etape] ? ` · <span class="ok-t">faite</span>` : ""}</div>`;
  h += [etapeOutils, etapeApple, etapeServeurs, etapeCodes, etapeVerification][etat.etape](o);
  const dernier = etat.etape === total - 1;
  h += `</div><div class="actions">${etat.etape > 0 ? `<button class="btn" data-etape="${etat.etape - 1}">Retour</button>` : `<button class="btn" data-vue="flotte">Plus tard</button>`}${etat.etape === 1 && !appleOk() && !applePassee() ? `<button class="btn lien-passer" data-passer-apple>Passer, sans WDA</button>` : ""}<button class="btn prim" data-etape="${dernier ? "bilan" : etat.etape + 1}">${dernier ? "Terminer" : "Continuer"}</button></div></div></div>`;
  return h;
}
// Outils pour les iPhones branchés sur ce poste (ferme locale) : scx suffit (session Rust) ; Python, pymobiledevice3
// et go-ios ne servent qu'à la V1 (modes vidéo que la session Rust ne fait pas encore, ou « moteur »: "python").
const outilsLocauxOk = (o) => { const l = o.local || {}; return !!l.scx; };
function etapeOutils(o) {
  const l = (ok, texte, aide, action = "") => `<div class="test"><span class="coche ${ok ? "ok" : "bad"}">${ic(ok ? "coche" : "croix")}</span>${texte}<span class="d">${ok ? "" : aide}</span>${ok ? "" : action}</div>`;
  const loc = o.local || {}, occ = etat.occupe.python;
  const installer = `<button class="btn petit bleu" data-installer-python ${occ ? "disabled" : ""}>${occ ? ic("relance", "tourne") + "Installation…" : "Installer"}</button>`;
  return `<h2>Les outils de ce poste</h2><p>ios-scrcpy vérifie ce dont il a besoin pour piloter ta flotte.</p>
    <div class="sous-t-assistant">Tes serveurs</div><div class="encadre">
    ${l(o.ssh, "SSH, pour joindre tes serveurs", "installe OpenSSH")}</div>
    <div class="sous-t-assistant">iPhones branchés sur ce poste <span class="facultatif-t">facultatif</span></div><div class="encadre">
    ${l(loc.scx, "Le programme scx", "cargo build --release -p scx")}
    ${WINDOWS ? l(loc.pilote_apple, "Le pilote USB d'Apple", "téléchargé chez Apple, sous sa licence", `<button class="btn petit bleu" data-pilote-apple ${etat.occupe.pilote ? "disabled" : ""}>${etat.occupe.pilote ? ic("relance", "tourne") + "Installation…" : "Installer"}</button>`) : ""}</div>
    ${WINDOWS ? "" : `<div class="sous-t-assistant">V1 (Python) <span class="facultatif-t">facultatif</span></div><p class="aide-v1">Seulement pour les images QuickTime, CoreDevice et Captures : le mode WDA passe par scx, sans Python ni go-ios.</p><div class="encadre">
    ${l(loc.script, "Le projet ios-scrcpy", "clone le dépôt dans ton dossier personnel")}
    ${l(loc.pymobiledevice3, "pymobiledevice3, pour l'image et le toucher", loc.python3 ? "environnement Python à installer" : "installe Python 3 d'abord", loc.python3 && loc.script ? installer : "")}
    ${l(loc.goios, "go-ios, pour lancer WDA", "seulement avec un compte développeur")}</div>`}
`;
}
document.addEventListener("click", async (e) => {
  if (e.target.closest("[data-pilote-apple]")) {
    etat.occupe.pilote = true; rendre();
    try { await invoke("installer_pilote_apple"); toast("Pilote USB d'Apple installé"); }
    catch (err) { toast(String(err), 9000); }
    delete etat.occupe.pilote; return lireOutils();
  }
  if (!e.target.closest("[data-installer-python]")) return;
  etat.occupe.python = true; rendre();
  try { await invoke("installer_python"); toast("pymobiledevice3 installé"); }
  catch (err) { toast(String(err), 9000); }
  delete etat.occupe.python; lireOutils();
});
function etapeApple(o) {
  const c = etat.cle;
  const connecte = !!etat.aid.etat?.connecte;
  // identifiant Apple : sur Mac seulement (ailleurs, le formulaire ne pouvait qu'échouer)
  const possible = aidPossible();
  const mode = !possible ? "cle" : etat.modeApple || (o.apple && !connecte ? "cle" : "identifiant");
  const bascule = !possible ? "" : `<div class="bascule-apple"><button data-mode-apple="identifiant" class="${mode === "identifiant" ? "actif" : ""}">Identifiant Apple</button><button data-mode-apple="cle" class="${mode === "cle" ? "actif" : ""}">Clé d'API</button></div>`;
  const note = applePassee() ? `<div class="note-passee">${ic("info")}<span>Étape passée : sans compte développeur, pas de WDA ; l'image passe par CoreDevice. Connecte-toi quand tu veux pour l'ajouter.</span></div>`
    : "";
  const facultatif = appleOk() ? "" : `<div class="note-passee">${ic("info")}<span><b>Facultatif.</b> Sans compte, l'iPhone s'affiche et se pilote déjà par CoreDevice (vidéo à partir d'iOS 27, sinon une capture par seconde). Un compte développeur Apple permet d'installer WDA, qui voit aussi l'écran des apps qui le masquent pendant une recopie (banques, vidéos protégées : écran noir en CoreDevice), avec des captures plus rapides. Tu peux le connecter plus tard.</span></div>`;
  if (mode === "identifiant") {
    return `<div class="titre-apple"><h2>Ton compte Apple</h2>${bascule}</div>${note}` + (connecte ? blocAidAssistant()
      : `<p>Connecte-toi comme dans Xcode.</p>${applePassee() ? "" : facultatif}${blocIdentifiantApple(true)}`);
  }
  let h = `<div class="titre-apple"><h2>Ton compte Apple</h2>${bascule}</div>${note}<p>Avec une clé d'API App Store Connect (compte payant), même les serveurs inscrivent et signent seuls.</p><div class="voie-cle-bloc">
    <p class="voie-cle">Crée une clé « Admin » dans App Store Connect › Utilisateurs et accès › Intégrations, puis dépose le fichier .p8 téléchargé. <a data-lien="https://appstoreconnect.apple.com/access/integrations/api">Ouvrir la page</a></p>
    <div class="depot" id="depot">${ic("fichier")}<b>${c.chemin ? esc(c.chemin.split(/[\\/]/).pop()) : "Dépose AuthKey_XXXX.p8 ici"}</b><span class="d">${c.chemin ? "Clique pour en choisir un autre" : "ou clique pour le choisir"}</span></div>
    <div class="champs"><div class="champ"><label>Identifiant de clé</label><input id="cle-id" value="${esc(c.id)}" placeholder="ABC123DEFG" spellcheck="false"></div>
      <div class="champ"><label>Émetteur (Issuer ID)</label><input id="cle-emetteur" value="${esc(c.emetteur)}" placeholder="xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx" spellcheck="false"></div></div>`;
  if (c.verif) h += `<div class="bandeau info">${ic("relance", "tourne")}<span>Vérification chez Apple…</span></div>`;
  else if (c.resultat) h += `<div class="bandeau ok">${ic("coche")}<span>Clé valide · équipe ${esc(c.resultat.equipe || "?")} · ${c.resultat.inscrits} iPhones inscrits sur ${c.resultat.limite}</span></div>`;
  else if (c.erreur) h += `<div class="bandeau bad">${ic("alerte")}<span>${esc(c.erreur)}</span></div>`;
  else if (o.apple) h += `<div class="bandeau ok">${ic("coche")}<span>Une clé est déjà configurée. Dépose-en une autre pour la remplacer.</span></div>`;
  if ((o.apple || c.resultat) && !o.signature) h += `<div class="bandeau warn">${ic("cle")}<span>Il reste à créer le certificat de signature d'ios-scrcpy.</span><a class="voir" data-creer-certificat>Le créer</a></div>`;
  return h + `</div>`;
}
// Ajouter un serveur : son adresse suffit. L'app y entre (avec le mot de passe, la première fois), reconnaît Linux ou
// Windows et si ios-scrcpy y tourne déjà, puis installe ce qui manque, à l'écran (événement « installation_serveur »).
const srv = () => (etat.srv ||= { preparer: false, suivi: null, saisie: {} });
// Le serveur SSH de Windows, à activer une fois sur le PC : la seule chose que l'app ne peut pas faire de loin
const COMMANDE_SSH_WINDOWS = "Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0; Set-Service sshd -StartupType Automatic; Start-Service sshd";
function assistantServeur() {
  const s = srv(), suivi = s.suivi;
  if (suivi) return suiviInstallation(suivi);
  if (s.preparer) {
    const retour = `<button class="lien-retour" data-preparer-srv="">${ic("chevron")}J'ai déjà un PC</button>`;
    const carte = (n, titre, texte, bouton = "") => `<div class="carte-prep"><span class="num">${n}</span><b>${titre}</b><p>${texte}</p>${bouton}</div>`;
    const os = s.os === "windows" ? "windows" : "linux";
    const bascule = `<div class="os-srv"><b>Quel système sur ce PC ?</b><div class="bascule-apple"><button data-os-srv="linux" class="${os === "linux" ? "actif" : ""}">Linux (conseillé)</button><button data-os-srv="windows" class="${os === "windows" ? "actif" : ""}">Windows</button></div></div>`;
    if (os === "windows") return `${retour}${bascule}<div class="prep-srv">
      ${carte(1, "Un PC en Ethernet", "Windows 10 ou 11, 64 bits. Câble réseau vers ta box, hub USB alimenté pour les iPhones.")}
      ${carte(2, "Ouvrir l'accès à l'app", "Sur ce PC : clic droit sur Démarrer › Terminal (administrateur), puis colle cette commande. Elle active le serveur SSH de Windows.", `<div class="liens-prep"><button class="btn petit" data-copier="${esc(COMMANDE_SSH_WINDOWS)}">${ic("copier")}Copier la commande</button></div>`)}
      ${carte(3, "Son adresse et ton nom", "Au même endroit : <code>ipconfig</code> donne l'adresse IPv4, <code>whoami</code> ton nom d'utilisateur (après la barre).")}
      </div><div class="pied-prep"><button class="btn bleu" data-preparer-srv="">C'est prêt, on l'ajoute</button></div>`;
    return `${retour}${bascule}<div class="prep-srv">
      ${carte(1, "Un PC en Ethernet", "N'importe lequel, même ancien. Câble réseau vers ta box, hub USB alimenté pour les iPhones.")}
      ${carte(2, "Debian sur une clé USB", "Démarre le PC sur la clé. Garde tout par défaut, coche juste « serveur SSH ».", `<div class="liens-prep"><button class="btn petit" data-lien="https://www.debian.org/download">Debian</button><button class="btn petit" data-lien="https://etcher.balena.io">balenaEtcher</button></div>`)}
      ${carte(3, "Son adresse", "Sur le PC, tape <code>hostname -I</code> : le premier nombre.")}
      </div><div class="pied-prep"><button class="btn bleu" data-preparer-srv="">C'est prêt, on l'ajoute</button></div>`;
  }
  const v = (k) => `name="${k}" value="${esc(s.saisie[k] || "")}"`;
  return `<form id="installation" class="form-serveur"><div class="champs">
    <div class="champ"><label>Adresse</label><input ${v("adresse")} placeholder="192.168.1.20" required autocomplete="off" spellcheck="false"><small>Ou son nom dans ~/.ssh/config</small></div>
    <div class="champ"><label>Utilisateur</label><input ${v("utilisateur")} placeholder="ton nom sur ce PC" autocomplete="off" spellcheck="false"><small>Vide avec un nom de ~/.ssh/config</small></div>
    <div class="champ"><label>Mot de passe</label><input name="mdp" type="password" placeholder="la première fois seulement" autocomplete="off"><small>Jamais gardé. Windows : pas le code PIN</small></div>
    <div class="champ"><label>Nom affiché</label><input ${v("nom")} placeholder="serveur-1" required autocomplete="off"><small>Le nom dans le menu de gauche</small></div>
  </div><div class="pied-form"><span class="muet">${ic("cadenas")}Linux ou Windows, l'app le voit seule et installe ce qui manque. Sous Windows, cela comprend le pilote USB d'Apple (sa licence est acceptée pour toi).</span><button class="btn bleu" type="submit">Ajouter</button></div></form>
  <button class="lien-retour apres-form" data-preparer-srv="1">Pas encore de PC ? On le prépare ensemble</button>`;
}
function suiviInstallation(x) {
  const fini = x.fini, rate = !!x.erreur;
  const etapes = (x.etapes || []).map((e) => `<li data-etat="${e.etat}"><span class="pastille">${e.etat === "fait" ? ic("coche") : e.etat === "erreur" ? ic("croix") : e.etat === "encours" ? ic("relance", "tourne") : ""}</span><div><b>${esc(e.titre)}</b>${e.detail ? `<small>${esc(e.detail)}</small>` : ""}</div></li>`).join("");
  const ts = x.tailscale_url ? `<div class="appel-ts">${ic("direct")}<div><b>Valide ce serveur sur Tailscale</b><small>Pour le joindre de partout. Connecte-toi, puis « Connect ».</small></div><button class="btn bleu" data-lien="${esc(x.tailscale_url)}">Ouvrir</button></div>` : "";
  const tete = fini ? `${ic("coche")}<b>${esc(x.nom)} est prêt</b><small>Branche un iPhone sur son hub : il entrera seul dans la ferme.</small>`
    : rate ? `${ic("croix")}<b>Ajout arrêté</b><small>${esc(x.erreur)}</small>`
    : `${ic("relance", "tourne")}<b>Ajout de ${esc(x.nom)}</b><small>Tu peux faire autre chose : ça continue tout seul.</small>`;
  const pied = fini ? `<button class="btn" data-fin-install>Ajouter un autre serveur</button>` : rate ? `<button class="btn" data-fin-install>Revenir</button>` : "";
  return `<div class="suivi-install ${fini ? "ok" : rate ? "rate" : ""}"><div class="tete-install">${tete}</div>${ts}<ol>${etapes}</ol>${pied ? `<div class="pied-prep">${pied}</div>` : ""}</div>`;
}
tauri?.event?.listen("installation_serveur", (ev) => { srv().suivi = ev.payload; if (ev.payload?.fini) lireFlotte(); rendre(); });
document.addEventListener("click", (e) => {
  const c = e.target.closest("[data-preparer-srv],[data-fin-install],[data-os-srv]");
  if (!c) return;
  if (c.dataset.osSrv) { srv().os = c.dataset.osSrv; return rendre(); }
  if (c.dataset.finInstall !== undefined) { if (!srv().suivi?.erreur) srv().saisie = {}; srv().suivi = null; }
  else srv().preparer = !!c.dataset.preparerSrv;
  rendre();
});
document.addEventListener("submit", async (e) => {
  if (e.target.id !== "installation") return;
  e.preventDefault(); e.stopImmediatePropagation();
  const f = new FormData(e.target);
  const u = String(f.get("utilisateur")).trim(), a = String(f.get("adresse")).trim(), nom = String(f.get("nom")).trim();
  srv().saisie = { utilisateur: u, adresse: a, nom }; // gardée si ça échoue (jamais le mot de passe)
  srv().suivi = { nom, etapes: [{ titre: "Connexion au serveur", etat: "encours", detail: "" }] };
  rendre();
  try { await invoke("installer_serveur", { nom, hote: u ? `${u}@${a}` : a, mdp: String(f.get("mdp") || "") }); lireFlotte(); lireOutils(); }
  catch (err) { const s = srv(); if (s.suivi && !s.suivi.erreur) s.suivi.erreur = String(err); rendre(); }
}, true);
function etapeServeurs() {
  const serveurs = etat.flotte.filter((m) => m.hote);
  return `<h2>Tes machines</h2><p>Là où les iPhones sont branchés : ce Mac, et tes serveurs (l'app y entre en SSH avec ta clé).</p>${blocFermeLocale()}
    <div class="sous-t-assistant">Ajouter un serveur</div>${WEB ? formulaireServeur() : assistantServeur()}
    <div class="lignes" style="margin-top:18px">${serveurs.map((m) => `<div><span class="pt ${m.ok ? "ok" : "bad"}"></span><b>${esc(m.machine)}</b><span class="d">${m.ok ? (m.ferme.telephones || []).length + " iPhones" : esc(m.erreur)}</span></div>`).join("")}</div>`;
}
function etapeCodes() {
  return `<h2>Les codes des iPhones</h2><p>Un code commun pour toute la flotte : la ferme s'en sert pour déverrouiller quand tu regardes, puis reverrouille au repos.</p>` + blocCodes();
}
function etapeVerification() {
  const prets = telephones().filter((t) => t.etat === "prêt");
  if (!prets.length) return `<h2>Vérification</h2><p>Il faut un iPhone prêt pour l'essai complet.</p><div class="vide">Aucun iPhone prêt pour l'instant.</div>`;
  const t = prets[0], cle = t.machine + "/" + t.nom, r = etat.tests[cle] || t.dernier_test || {};
  const l = (nom, x, d) => `<div class="test"><span class="coche ${x ? (x.ok ? "ok" : "bad") : ""}">${x ? ic(x.ok ? "coche" : "croix") : ""}</span>${nom}<span class="d">${x ? esc(d(x)) : ""}</span></div>`;
  return `<h2>Vérification</h2><p>Un essai complet sur <b>${esc(t.nom)}</b> (${esc(t.machine)}) : WDA, doigt, déverrouillage par code, image de l'écran.</p><div class="encadre">
    ${l("WDA répond", r.wda, () => "")}${l("Doigt HID branché", r.doigt, () => "")}${l("Déverrouillage par code", r.deverrouillage, (x) => (x.ms / 1000).toFixed(1) + " s")}${l("Image de l'écran", r.image, (x) => x.ms + " ms")}</div>
    <div><button class="btn bleu" data-tester="${esc(t.nom)}" data-m="${esc(t.machine)}" ${etat.occupe[cle + "tester"] ? "disabled" : ""}>${etat.occupe[cle + "tester"] ? ic("relance", "tourne") : ic("test")}Lancer l'essai</button></div>`;
}

// ---------------------------------------------------------------- tutoriels
const tutoFaits = () => (etat.tutoFaits ||= JSON.parse(localStorage.getItem("tutoFaits") || "{}"));
const cleTuto = (e) => `${etat.tuto.os}:${etat.tuto.compte}:${e.titre}`;
function pageTutoriels() {
  const b = (g, v, texte) => `<button data-tuto="${g}:${v}" class="${etat.tuto[g] === v ? "actif" : ""}">${texte}</button>`;
  if (!["mac", "linux"].includes(etat.tuto.os)) etat.tuto.os = "mac";
  const t = tutoriel(etat.tuto.os, etat.tuto.compte), faits = tutoFaits();
  const n = t.etapes.length, i = Math.min(Math.max(etat.tuto.i || 0, 0), n - 1), e = t.etapes[i];
  const nb = t.etapes.filter((x) => faits[cleTuto(x)]).length;
  let liste = "", groupe = "";
  t.etapes.forEach((x, k) => {
    if (x.groupe !== groupe) { groupe = x.groupe; liste += `<div class="groupe-tuto">${esc(groupe)}</div>`; }
    const f = faits[cleTuto(x)];
    liste += `<a data-tuto-i="${k}" class="${k === i ? "actif" : f ? "fait" : ""}"><span class="num ${f ? "ok" : k === i ? "actif" : ""}">${f ? ic("coche") : k + 1}</span>${esc(x.titre)}</a>`;
  });
  const chemin = e.chemin ? `<div class="chemin-tuto">${e.chemin.map((c) => `<span>${esc(c)}</span>`).join(ic("chevron", "sep"))}${e.valeur ? `${ic("chevron", "sep")}<span class="valeur">${esc(e.valeur)}</span>` : ""}</div>` : "";
  const code = e.code ? `<div class="commande"><pre class="selectionnable">${esc(e.code)}</pre><button class="btn" data-copier="${esc(e.code)}" title="Copier">${ic("copier")}</button></div>` : "";
  const liens = e.vue || e.lien ? `<div class="liens">${e.vue ? `<button class="btn bleu" data-vue="${e.vue[1]}" ${e.vue[2] != null ? `data-etape="${e.vue[2]}"` : ""}>${esc(e.vue[0])}</button>` : ""}${e.lien ? `<button class="btn" data-lien="${esc(e.lien[1])}">${ic("direct")}${esc(e.lien[0])}</button>` : ""}</div>` : "";
  const fait = faits[cleTuto(e)];
  return `<div class="entete" data-tauri-drag-region><div data-tauri-drag-region><h1 data-tauri-drag-region>Tutoriels</h1></div>
    <div class="segments-tuto"><div class="segment">${b("os", "mac", "Mac")}${b("os", "linux", "Serveur Linux")}</div><div class="segment">${b("compte", "avec", "Compte développeur")}${b("compte", "sans", "Compte gratuit")}</div></div></div>
    <div class="assistant tuto"><div class="etapes"><h3>${esc(t.titre)}</h3><div class="avance"><div class="jauge"><i style="width:${(nb / n) * 100}%"></i></div><span>${nb} sur ${n} faites</span></div>${liste}</div>
    <div class="contenu"><div class="defile-assistant carte-tuto">
      <div class="pas">${esc(e.groupe)} · ${i + 1} sur ${n}${e.duree ? ` · ${esc(e.duree)}` : ""}</div>
      <div class="icone-tuto">${ic(e.ic || "info")}</div>
      <h2>${esc(e.titre)}</h2><p class="court-tuto">${esc(e.court)}</p>
      ${chemin}${code}${liens}
      ${e.plus ? `<details class="plus-tuto"><summary>En savoir plus</summary><p>${esc(e.plus)}</p></details>` : ""}
    </div><div class="actions">${i > 0 ? `<button class="btn" data-tuto-i="${i - 1}">Retour</button>` : "<span></span>"}<button class="btn ${fait ? "" : "prim"}" data-tuto-fait="${i}">${fait ? ic("coche") + "Fait" : i < n - 1 ? "C'est fait, suivant" : "C'est fait"}</button></div></div></div>`;
}
document.addEventListener("click", (ev) => {
  const a = ev.target.closest("[data-tuto-i],[data-tuto-fait]");
  if (!a) return;
  const t = tutoriel(etat.tuto.os, etat.tuto.compte);
  if (a.dataset.tutoI !== undefined) etat.tuto.i = +a.dataset.tutoI;
  else {
    const k = +a.dataset.tutoFait, e = t.etapes[k], f = tutoFaits(), c = cleTuto(e);
    if (f[c]) delete f[c]; else { f[c] = true; if (k < t.etapes.length - 1) etat.tuto.i = k + 1; }
    localStorage.setItem("tutoFaits", JSON.stringify(f));
  }
  rendre();
});

// ---------------------------------------------------------------- rendu
const PAGES = { flotte: pageFlotte, traiter: pageTraiter, setup: pageSetup, arrivee: pageArrivee, tel: pageTel, serveurs: pageServeurs, apple: pageApple, codes: pageCodes, assistant: pageAssistant, tutoriels: pageTutoriels, parametres: pageParametres, apple: () => { etat.onglet = "apple"; etat.vue = "parametres"; return pageParametres(); }, codes: () => { etat.onglet = "codes"; etat.vue = "parametres"; return pageParametres(); }, serveurs: () => { etat.onglet = "serveurs"; etat.vue = "parametres"; return pageParametres(); } };
// Mise à jour de la flotte sans toucher aux écrans des cartes : même cartes dans le même ordre, chacune
// garde son écran (iframe), le reste est remplacé. Faux si la page a changé de forme (tout est redessiné).
// Met la flotte à jour sans la reconstruire : les cartes en direct gardent leur iframe (une iframe recréée ou
// déplacée se recharge et coupe le flux). Une carte qui part s'efface, les autres glissent à leur nouvelle
// place (FLIP), une carte qui arrive apparaît. Rend false quand la structure a trop changé (rendu complet).
const cleCarte = (c) => c.dataset.m + "/" + c.dataset.tel;
// Une machine arrive, part ou s'avère éteinte : ses blocs sont posés ou retirés autour des grilles déjà là, qui ne
// bougent pas (refaire la page couperait tous les écrans en direct). Rend les paires [ancien, nouveau] qui restent,
// ou null : même structure, ou page trop différente (autre machine choisie, rangement changé) à refaire entière.
function alignerFlotte(page, vieux, nouveaux) {
  const cle = (x) => x.dataset.grille || "", titre = (l) => l.find((x) => x.classList.contains("entete"))?.querySelector("h1")?.textContent;
  const grilles = (l) => l.filter(cle).map(cle);
  if (titre(vieux) !== titre(nouveaux)) return null;
  if (vieux.length === nouveaux.length && grilles(vieux).join("|") === grilles(nouveaux).join("|")) return null;
  const restent = grilles(vieux).filter((k) => grilles(nouveaux).includes(k));
  if (!restent.length || restent.join("|") !== grilles(nouveaux).filter((k) => restent.includes(k)).join("|")) return null;
  const tranches = (l) => l.reduce((t, x) => { t.at(-1).push(x); if (restent.includes(cle(x))) t.push([]); return t; }, [[]]);
  const a = tranches(vieux), b = tranches(nouveaux), paires = [];
  a.forEach((ta, i) => {
    const tb = b[i], pivot = restent.includes(cle(ta.at(-1) || page)) ? ta.at(-1) : null;
    const avant = pivot ? ta.slice(0, -1) : ta, apres = pivot ? tb.slice(0, -1) : tb;
    if (avant.length === apres.length && avant.every((v, j) => v.tagName === apres[j].tagName && cle(v) === cle(apres[j]))) avant.forEach((v, j) => paires.push([v, apres[j]]));
    else {
      // le haut de page reste en place ; le reste de la tranche est remplacé
      const garde = avant[0]?.classList.contains("entete") && apres[0]?.classList.contains("entete") ? 1 : 0;
      if (garde) paires.push([avant[0], apres[0]]);
      avant.slice(garde).forEach((v) => v.remove());
      for (const n of apres.slice(garde)) {
        const c = n.cloneNode(true);
        page.insertBefore(c, pivot);
        if (pref("animations")) c.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 220, easing: "ease-out" });
      }
    }
    if (pivot) paires.push([pivot, tb.at(-1)]);
  });
  return paires;
}
function majFlotte(page) {
  const neuf = document.createElement("div");
  neuf.innerHTML = pageFlotte();
  traduire(neuf);
  let vieux = [...page.children].filter((x) => !x.classList.contains("sortante")), nouveaux = [...neuf.children];
  const paires = alignerFlotte(page, vieux, nouveaux);
  if (paires) { vieux = paires.map((x) => x[0]); nouveaux = paires.map((x) => x[1]); }
  if (vieux.length !== nouveaux.length || vieux.some((v, i) => v.tagName !== nouveaux[i].tagName || (v.classList.contains("grille") !== nouveaux[i].classList.contains("grille")))) return false;
  // les cartes qui restent doivent garder leur ordre (sinon il faudrait déplacer des iframes)
  for (let i = 0; i < vieux.length; i++) {
    if (!vieux[i].classList.contains("grille")) continue;
    const garde = new Set([...nouveaux[i].querySelectorAll(".tel[data-tel]")].map(cleCarte));
    const avant = [...vieux[i].querySelectorAll(".tel[data-tel]:not(.sortante)")].map(cleCarte).filter((k) => garde.has(k));
    const apres = [...nouveaux[i].querySelectorAll(".tel[data-tel]")].map(cleCarte).filter((k) => avant.includes(k));
    if (avant.join("|") !== apres.join("|")) return false;
  }
  const anime = pref("animations");
  vieux.forEach((v, i) => {
    const n = nouveaux[i];
    if (v.classList.contains("grille")) { if (n.dataset.grille) v.dataset.grille = n.dataset.grille; return majGrille(v, n, anime); }
    if (v.classList.contains("recherche-flotte") && n.classList.contains("recherche-flotte")) return; // saisie et clavier gardés
    if (v.outerHTML === n.outerHTML) return;
    if (v.classList.contains("entete")) {
      const titreAvant = v.querySelector("h1")?.textContent;
      const copie = n.cloneNode(true);
      v.replaceWith(copie);
      if (anime && titreAvant !== copie.querySelector("h1")?.textContent) copie.querySelector("h1").animate([{ opacity: 0, transform: "translateY(3px)" }, { opacity: 1, transform: "none" }], { duration: 220, easing: "ease-out" });
      return;
    }
    if (v.classList.contains("tuiles") && v.children.length === n.children.length) {
      // tuiles : valeurs remplacées sur place, les jauges glissent
      [...v.children].forEach((t, j) => {
        const u = n.children[j];
        if (t.outerHTML === u.outerHTML) return;
        t.className = u.className;
        for (const sel of [".l", ".v"]) { const a = t.querySelector(sel), b = u.querySelector(sel); if (a && b && a.innerHTML !== b.innerHTML) a.innerHTML = b.innerHTML; }
        const ja = t.querySelector(".jauge"), jb = u.querySelector(".jauge");
        if (ja && jb) { ja.className = jb.className; ja.firstElementChild.style.width = jb.firstElementChild.style.width; }
        else if (!!ja !== !!jb) t.innerHTML = u.innerHTML;
      });
      return;
    }
    if (v.classList.contains("groupe") && v.querySelector(".oeil-attente") && n.querySelector(".oeil-attente")) {
      // l'œil : même bouton, classe et texte changés (sa couleur passe en fondu)
      const a = v.querySelector(".oeil-attente"), b = n.querySelector(".oeil-attente");
      a.className = b.className; a.title = b.title;
      if (a.innerHTML !== b.innerHTML) { a.innerHTML = b.innerHTML; if (anime) a.animate([{ transform: "scale(.94)" }, { transform: "none" }], { duration: 220, easing: "cubic-bezier(.2,.8,.2,1)" }); }
      [...v.childNodes].forEach((x) => { if (x !== a) x.remove(); });
      [...n.childNodes].forEach((x) => { if (!(x.classList && x.classList.contains("oeil-attente"))) v.insertBefore(x.cloneNode(true), a); });
      return;
    }
    v.replaceWith(n.cloneNode(true));
  });
  return true;
}
function majCarte(carte, n) {
  if (carte.className !== n.className) carte.className = n.className;
  if (carte.title !== n.title) carte.title = n.title;
  const garde = carte.querySelector(".ecran"), ecranNeuf = n.querySelector(".ecran");
  const url = (e) => e?.querySelector("iframe")?.dataset.url || "";
  // l'écran change de nature (iframe ↔ image ↔ attente) ou de flux : seul cet écran est refait
  if (!garde || url(garde) !== url(ecranNeuf) || (!url(garde) && garde.innerHTML !== ecranNeuf.innerHTML)) {
    if (garde) garde.replaceWith(ecranNeuf.cloneNode(true)); else carte.innerHTML = n.innerHTML;
    if (garde) [...carte.children].forEach((x) => { if (!x.classList.contains("ecran")) x.remove(); });
  }
  const ecran = carte.querySelector(".ecran");
  // le reste de la carte n'est refait que s'il a changé : refait à chaque rendu, il clignotait
  const reste = (c) => [...c.children].map((x) => (x.classList.contains("ecran") ? "|" : x.outerHTML)).join("");
  if (reste(carte) !== reste(n)) {
    [...carte.children].forEach((x) => { if (x !== ecran) x.remove(); });
    let avant = true;
    [...n.children].forEach((enfant) => {
      if (enfant.classList.contains("ecran")) { avant = false; return; }
      if (avant) ecran.before(enfant.cloneNode(true)); else carte.appendChild(enfant.cloneNode(true));
    });
  }
  // le voile « écran éteint » suit l'état, l'iframe reste
  if (url(ecran)) {
    const voile = ecranNeuf.querySelector(".eteint"), pose = ecran.querySelector(".eteint");
    if (voile?.outerHTML !== pose?.outerHTML) {
      pose?.remove();
      if (voile) ecran.appendChild(voile.cloneNode(true));
    }
  }
}
function majGrille(grille, neuve, anime) {
  const cartesNeuves = [...neuve.querySelectorAll(".tel[data-tel]")];
  const parCle = new Map([...grille.querySelectorAll(".tel[data-tel]:not(.sortante)")].map((c) => [cleCarte(c), c]));
  const garder = new Set(cartesNeuves.map(cleCarte));
  // First : où sont les cartes avant
  const avant = new Map([...parCle.values()].map((c) => [c, c.getBoundingClientRect()]));
  const gr = grille.getBoundingClientRect();
  // les partantes sortent du flux (posées en absolu à leur place) et s'effacent
  for (const [k, c] of parCle) {
    if (garder.has(k)) continue;
    parCle.delete(k);
    const r = avant.get(c);
    c.classList.add("sortante");
    Object.assign(c.style, { position: "absolute", left: r.left - gr.left + "px", top: r.top - gr.top + "px", width: r.width + "px", height: r.height + "px", margin: 0, pointerEvents: "none" });
    if (anime) c.animate([{ opacity: 1, transform: "none" }, { opacity: 0, transform: "scale(.92)" }], { duration: 260, easing: "ease", fill: "forwards" }).onfinish = () => c.remove();
    else c.remove();
  }
  // les cartes restantes mises à jour sur place, les nouvelles insérées à leur rang
  let curseur = grille.firstElementChild;
  const passer = () => { while (curseur && curseur.classList.contains("sortante")) curseur = curseur.nextElementSibling; };
  const entrees = [];
  for (const n of cartesNeuves) {
    passer();
    const c = parCle.get(cleCarte(n));
    if (c) { majCarte(c, n); curseur = c.nextElementSibling; continue; }
    const neuve = n.cloneNode(true);
    grille.insertBefore(neuve, curseur);
    entrees.push(neuve);
  }
  if (!anime) return;
  // Last, Invert, Play : les restantes glissent de leur ancienne place à la nouvelle
  for (const [c, r] of avant) {
    if (c.classList.contains("sortante")) continue;
    const r2 = c.getBoundingClientRect(), dx = r.left - r2.left, dy = r.top - r2.top;
    if (dx || dy) c.animate([{ transform: `translate(${dx}px, ${dy}px)` }, { transform: "none" }], { duration: 380, easing: "cubic-bezier(.32,.72,0,1)" });
  }
  for (const c of entrees) c.animate([{ opacity: 0, transform: "scale(.94)" }, { opacity: 1, transform: "none" }], { duration: 300, delay: 60, easing: "cubic-bezier(.2,.8,.2,1)", fill: "backwards" });
}
function rendre() {
  rendreNav();
  majReglagesMachine();
  const page = document.getElementById("page");
  const actif = document.activeElement;
  // avancement relu chaque seconde : mis à jour sur place, sans perdre un champ en cours de frappe
  if (etat.vue === "setup" && page.dataset.rendu === "setup") {
    const html = pageSetup();
    if (page._html !== html) { const t = document.createElement("div"); t.innerHTML = html; morph(page, t); page._html = html; }
    return;
  }
  const cherche = actif?.id === "recherche-flotte" && etat.vue === "flotte" && page.dataset.rendu === "flotte";
  if (!cherche && actif && page.contains(actif) && (["INPUT", "SELECT"].includes(actif.tagName) || actif.isContentEditable)) return; // saisie en cours
  if (etat.vue === "tel") {
    const t = trouverTel(etat.machine, etat.tel);
    const cadre = page.querySelector(".cadre");
    if (t && cadre && cadre.dataset.cle === t.machine + "/" + t.nom && cadre.dataset.forme === formeCadre(t.mesures?.modele) && cadre.dataset.url === (etat.directs[t.machine + "/" + t.nom] ? etat.directs[t.machine + "/" + t.nom] + paramCamera(t) : "")) {
      page.querySelector(".boutons-tel").outerHTML = gaucheTel(t).match(/<div class="boutons-tel">[\s\S]*?<\/div>/)[0];
      const tete = document.getElementById("tete-tel");
      // en place (morph) : la bulle de signature survolée ne se refait pas, donc ne clignote pas, à chaque seconde
      if (tete) { const neuf = teteTel(t); if (tete.dataset.html !== neuf) { const tmp = document.createElement("div"); tmp.innerHTML = neuf; morph(tete, tmp); tete.dataset.html = neuf; } }
      const tmp = document.createElement("div"); tmp.innerHTML = droiteTel(t);
      const droite = document.getElementById("droite"), avant = droite.querySelector(".corps-tel")?.dataset.onglet;
      if (avant && avant !== tmp.querySelector(".corps-tel")?.dataset.onglet) droite.innerHTML = tmp.innerHTML; else morph(droite, tmp);
      return;
    }
  }
  // même flotte déjà affichée : mise à jour sur place (flux gardés, cartes animées)
  if (etat.vue === "flotte" && page.dataset.rendu === "flotte" && majFlotte(page)) { appliquerRecherche(); return majComptes(); }
  if (cherche) return; // refaire toute la page fermerait le clavier : au prochain rendu
  const haut = page.scrollTop;
  // flotte refaite (rangement par machine changé…) : chaque carte part de son ancienne place
  const avant = etat.vue === "flotte" && page.dataset.rendu === "flotte" && pref("animations")
    ? new Map([...page.querySelectorAll(".tel[data-tel]")].map((c) => [cleCarte(c), c.getBoundingClientRect()])) : null;
  // Ce que la personne a ouvert ou tapé survit au rendu : volets dépliés/repliés, champs remplis
  const memeVue = page.dataset.rendu === etat.vue;
  const volets = memeVue ? new Map([...page.querySelectorAll("details")].map((d) => [d.querySelector("summary")?.textContent || "", d.open])) : null;
  const champs = memeVue ? new Map([...page.querySelectorAll("input[name], input[id], textarea[id]")]
    .filter((i) => !["checkbox", "radio", "file"].includes(i.type) && i.value !== i.defaultValue)
    .map((i) => [i.id || i.name, i.value])) : null;
  const html = PAGES[etat.vue]();
  // rien n'a changé : on ne touche à rien (défilement, sélection et focus restent où ils sont)
  if (memeVue && page._html === html) { placerAssistant(); appliquerRecherche(); return majComptes(); }
  // zones qui défilent dans la page (contenu de la mise en route…) : remises au même endroit après le rendu
  const defiles = memeVue ? [...page.querySelectorAll("div")].filter((e) => e.scrollTop > 0 && e.className).map((e) => [e.className, e.scrollTop]) : [];
  page.innerHTML = html; page._html = html;
  etoilesCoches(page);
  for (const [c, t] of defiles) { const e = page.querySelector("." + c.trim().split(/\s+/).map(CSS.escape).join(".")); if (e) e.scrollTop = t; }
  if (volets) page.querySelectorAll("details").forEach((d) => { const o = volets.get(d.querySelector("summary")?.textContent || ""); if (o !== undefined) d.open = o; });
  if (champs) page.querySelectorAll("input[name], input[id], textarea[id]").forEach((i) => { const v = champs.get(i.id || i.name); if (v !== undefined) i.value = v; });
  if (avant && avant.size) {
    page.querySelectorAll(".tel[data-tel]").forEach((c, i) => {
      const a = avant.get(cleCarte(c)), b = c.getBoundingClientRect();
      if (a) c.animate([{ transform: `translate(${a.left - b.left}px, ${a.top - b.top}px)` }, { transform: "none" }], { duration: 420, easing: "cubic-bezier(.32,.72,0,1)" });
      else c.animate([{ opacity: 0, transform: "scale(.96)" }, { opacity: 1, transform: "none" }], { duration: 260, delay: i * 20, easing: "ease-out", fill: "backwards" });
    });
    page.querySelectorAll(".groupe").forEach((g) => g.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 260, easing: "ease-out" }));
  }
  page.dataset.rendu = etat.vue;
  appliquerRecherche();
  page.scrollTop = haut;
  placerAssistant();
  eclatsAssistant();
  majComptes();
}
// La boîte de Mise en route posée sur la grille du fond (points tous les 22 px, à 11 + 22k) : ses bords
// tombent entre deux points et il y a autant de points de chaque côté, à gauche/droite comme en haut/bas.
// Origine de la grille du fond : centrée dans la zone de droite (même marge entre son bord et le premier point
// des deux côtés), pour que tout ce qui y est centré tombe juste sur la grille.
function origineGrille() {
  const r = document.getElementById("page")?.getBoundingClientRect();
  if (!r || !r.width) return { x: 11, y: 11 };
  const premier = (debut, long) => debut + ((long % 22) + 22) / 2;
  return { x: premier(r.left, r.width), y: premier(r.top, r.height) };
}
function placerAssistant() {
  const page = document.getElementById("page"), boite = page.querySelector(".assistant");
  if (etat.vue !== "assistant" || !boite) return;
  const PAS = 22, r = page.getBoundingClientRect(), g = origineGrille();
  const cote = (debut, fin, max, marge, o) => {
    let n = Math.max(1, Math.round(marge / PAS));
    const premier = o, dernier = o + Math.floor((fin - o) / PAS - 1e-6) * PAS;
    for (;;) {
      const a = premier + PAS * (n - 1) + 11, b = dernier - PAS * (n - 1) - 11;
      if (b - a <= max || b - a <= 2 * PAS) return [a - debut, b - a];
      n++;
    }
  };
  const [x, l] = cote(r.left, r.right, 1000, 30, g.x), [y, h] = cote(r.top, r.bottom, 600, 30, g.y);
  Object.assign(boite.style, { position: "absolute", left: x + "px", top: y + "px", width: l + "px", height: h + "px", maxWidth: "none", margin: "0" });
}
addEventListener("resize", () => placerAssistant());
// Cliché de l'écran d'une carte en direct (demandé à sa page, qui répond par une image)
function clicheCarte(carte) {
  if (carte?.querySelector?.(".place-ecran")) return clicheVue();
  const f = carte?.querySelector(".ecran iframe, .vitre iframe");
  if (!f) return Promise.resolve(carte?.querySelector(".ecran img, .vitre img")?.src || null);
  return new Promise((ok) => {
    const fin = setTimeout(() => { removeEventListener("message", lire); ok(null); }, 160);
    function lire(e) { if (e.source === f.contentWindow && e.data && e.data.scx_cliche) { clearTimeout(fin); removeEventListener("message", lire); ok(e.data.scx_cliche); } }
    addEventListener("message", lire);
    f.contentWindow.postMessage({ scx_cliche: true }, "*");
  });
}
// Avant de redessiner la grille (regroupement, masquage) : chaque carte en direct garde sa dernière image dessous,
// et son nouveau direct ne passe devant qu'à sa première image (au lieu d'un écran noir pendant la reconnexion)
async function garderImagesCartes() {
  await Promise.all([...document.querySelectorAll(".tel[data-tel]")].map(async (carte) => {
    if (!carte.querySelector("iframe.vu")) return;
    const cle = carte.dataset.m + "/" + carte.dataset.tel, src = await clicheCarte(carte);
    if (src) etat.vignettes[cle] = { ...(etat.vignettes[cle] || {}), src };
    delete etat.vuCarte[cle];
  }));
}
const ANIM = { duration: 340, easing: "cubic-bezier(.32,.72,0,1)" };
function deplacer(el, depuis, cible = el, sens = 1) {
  // FLIP à échelle unique (jamais déformé) : « cible » (l'écran dans l'élément) part du rectangle « depuis »
  if (!pref("animations")) return;
  const r = el.getBoundingClientRect(), c = cible.getBoundingClientRect();
  // l'écran part centré dans « depuis », entier (SE : écran plus large que sa carte, bandes noires)
  const s = Math.min(depuis.height / c.height, depuis.width / c.width);
  const dx = depuis.left + (depuis.width - c.width * s) / 2, dy = depuis.top + (depuis.height - c.height * s) / 2;
  const tx = dx - r.left - (c.left - r.left) * s, ty = dy - r.top - (c.top - r.top) * s;
  el.style.transformOrigin = "0 0";
  el.animate([{ transform: `translate(${tx}px, ${ty}px) scale(${s})` }, { transform: "none" }], ANIM);
}
async function ouvrirTel(machine, nom) {
  const carte = [...document.querySelectorAll(".tel[data-tel]")].find((c) => c.dataset.m === machine && c.dataset.tel === nom);
  const depuis = carte?.querySelector(".ecran")?.getBoundingClientRect();
  const cle = machine + "/" + nom;
  // Seulement l'image du direct de la carte, prise à l'instant : jamais une ancienne vignette (pas à jour, moins
  // nette, cadrée autrement que le direct). Sans carte en direct (barre de gauche, autre fiche) : écran de chargement.
  etat.cliches[cle] = carte?.querySelector("iframe.vu") ? await clicheCarte(carte) : null;
  // la liste reprend où elle était au retour (elle remontait tout en haut, la carte hors de vue)
  etat.hautListe = { vue: etat.vue, machine: etat.machine, haut: document.getElementById("page").scrollTop };
  aller("tel", { machine, tel: nom });
  const cadre = document.querySelector(".cadre"), vitre = cadre?.querySelector(".vitre");
  if (depuis && vitre && pref("animations")) {
    deplacer(cadre, depuis, vitre);
    for (const el of [document.getElementById("droite"), document.querySelector(".boutons-tel"), document.querySelector(".retour")])
      el?.animate([{ opacity: 0 }, { opacity: 0, offset: 0.35 }, { opacity: 1 }], ANIM);
  }
}
async function fermerTel(vue = "flotte", extra = {}) {
  // L'écran de la fiche (en image) rétrécit jusqu'à sa carte pendant que la flotte apparaît en fondu
  const vitre = document.querySelector(".cadre .vitre");
  const quitte = etat.machine + "/" + etat.tel;
  // vers une autre page que la flotte (Mise en route, Réglages…) : pas de carte où revenir, la page change net
  // (l'écran qui s'effaçait en fondu par-dessus faisait un voile noir)
  if (!vitre || !pref("animations") || vue !== "flotte") return aller(vue, extra);
  const r = vitre.getBoundingClientRect(), rayon = getComputedStyle(vitre).borderRadius;
  const image = await clicheCarte(document.querySelector(".cadre"));
  const fantome = document.createElement("div");
  fantome.className = "fantome";
  Object.assign(fantome.style, { left: r.left + "px", top: r.top + "px", width: r.width + "px", height: r.height + "px", borderRadius: rayon });
  if (image) fantome.innerHTML = `<img src="${image}" alt="">`;
  document.body.appendChild(fantome);
  fermerVueEcran(); // la vue native passerait devant l'animation
  aller(vue, { ...extra, sansAnimation: true });
  const page = document.getElementById("page");
  const h = etat.hautListe;
  if (h && h.vue === vue && (h.machine ?? null) === (extra.machine ?? null)) page.scrollTop = h.haut;
  page.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 220, easing: "ease-out" });
  const carte = [...document.querySelectorAll(".tel[data-tel]")].find((c) => c.dataset.m + "/" + c.dataset.tel === quitte);
  const ecran = carte?.querySelector(".ecran");
  if (!ecran) return fantome.remove(); // carte masquée ou hors de la vue : rien à rejoindre
  // l'écran de la fiche tient entier dans la carte, centré (SE : écran plus large que la carte, bandes noires)
  const e = ecran.getBoundingClientRect(), s = Math.min(e.height / r.height, e.width / r.width);
  const tx = e.left + (e.width - r.width * s) / 2 - r.left, ty = e.top + (e.height - r.height * s) / 2 - r.top;
  ecran.style.opacity = 0;
  const anim = fantome.animate([{ transform: "none" }, { transform: `translate(${tx}px, ${ty}px) scale(${s})` }], { ...ANIM, fill: "forwards" });
  anim.onfinish = () => { ecran.style.opacity = ""; fantome.remove(); };
}
const historique = { avant: [], apres: [], enCours: false };
const pageActuelle = () => ({ vue: etat.vue, machine: etat.machine, tel: etat.tel, onglet: etat.onglet });
async function naviguer(sens) {
  if (historique.enCours) return;
  const de = sens < 0 ? historique.avant : historique.apres, vers = sens < 0 ? historique.apres : historique.avant;
  const p = de.pop();
  if (!p) return;
  vers.push(pageActuelle());
  historique.enCours = true;
  const extra = { machine: p.machine, tel: p.tel, ...(p.onglet ? { onglet: p.onglet } : {}) };
  try {
    // mêmes animations qu'au clic : la fiche s'ouvre depuis sa carte et se referme vers elle
    if (p.vue === "tel" && etat.vue !== "tel") await ouvrirTel(p.machine, p.tel);
    else if (etat.vue === "tel" && p.vue !== "tel") await fermerTel(p.vue, extra);
    else {
      const avant = pageActuelle();
      aller(p.vue, { ...extra, sansAnimation: true });
      if (pref("animations") && (avant.vue !== p.vue || avant.machine !== p.machine || avant.tel !== p.tel)) {
        const page = document.getElementById("page");
        for (const a of page.getAnimations()) a.cancel();
        page.animate([{ opacity: 0, transform: `translateX(${sens * 14}px)` }, { opacity: 1, transform: "none" }], { duration: 200, easing: "cubic-bezier(.2,.8,.2,1)" });
      }
    }
  } finally { historique.enCours = false; }
}
function aller(vue, extra = {}) {
  if (!historique.enCours) {
    const ici = pageActuelle(), la = { vue, machine: extra.machine ?? null, tel: extra.tel ?? null };
    if (ici.vue && (ici.vue !== la.vue || ici.machine !== la.machine || ici.tel !== la.tel)) {
      historique.avant.push(ici); if (historique.avant.length > 50) historique.avant.shift();
      if (WEB) history.pushState({ scx: true }, ""); // retour du navigateur (geste du téléphone) = page précédente
      historique.apres.length = 0;
    }
  }
  // Compte Apple, Codes et Serveurs sont des onglets des Paramètres
  if (["apple", "codes", "serveurs"].includes(vue)) { etat.onglet = vue; vue = "parametres"; }
  const vueAvant = etat.vue, machineAvant = etat.machine;
  if (document.activeElement?.id === "recherche-flotte") document.activeElement.blur();
  const quitte = etat.vue === "tel" ? [etat.machine, etat.tel] : null;
  Object.assign(etat, { vue, machine: null, tel: null, arrivee: null }, extra);
  if (quitte && vue !== "tel") lireVignette(quitte[0], quitte[1]);
  document.getElementById("page").scrollTop = 0;
  if (vue === "apple") lireApple(true);
  if (vue === "assistant") lireOutils();
  if (vue === "setup") lireSetup();
  if (vue === "tel") {
    noterRecent(etat.machine + "/" + etat.tel);
    lireInfos(); ouvrirDirect();
    const k = "m:" + etat.machine;
    if (navAuto && navAuto !== k) { deplies.delete(navAuto); navAuto = null; }
    if (!deplies.has(k)) { deplies.add(k); navAuto = k; }
    garderDeplies();
  } else if (navAuto) { deplies.delete(navAuto); navAuto = null; garderDeplies(); }
  const change = !quitte || vue !== "tel";
  rendre();
  if (vue === vueAvant && vue === "assistant" && pref("animations")) {
    document.querySelector(".assistant .contenu")?.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 160, easing: "ease-out" });
  } else if (change && (vue !== vueAvant || (etat.machine !== machineAvant && vue !== "flotte")) && vue !== "tel" && !extra.sansAnimation && pref("animations")) {
    const page = document.getElementById("page");
    for (const a of page.getAnimations()) a.cancel();
    page.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 160, easing: "ease-out" });
  }
}

let minuteurToast;
function toast(texte, ms = 4000, action = null) {
  const t = document.getElementById("toast");
  noter(`message affiché : ${texte}`);
  t.textContent = texte; t.hidden = false; t.classList.remove("part");
  if (action) {
    const b = document.createElement("button");
    b.className = "action-toast"; b.textContent = action.texte;
    b.onclick = (e) => { e.stopPropagation(); action.faire(); t.classList.add("part"); };
    t.appendChild(b);
  }
  clearTimeout(minuteurToast);
  minuteurToast = setTimeout(() => { t.classList.add("part"); minuteurToast = setTimeout(() => (t.hidden = true), 200); }, ms);
}

// ---------------------------------------------------------------- lectures
async function lireFlotte() {
  if (lireFlotte.enCours) return;
  invoke("ferme_locale_etat").then((e) => { etat.fermeLocale = e; }).catch(() => {});
  lireFlotte.enCours = true; if (!lireFlotte.n) trace("flotte demandée"); lireFlotte.n = (lireFlotte.n || 0) + 1;
  try { etat.flotte = await invoke("flotte"); etat.lu = true;
    for (const t of telephones()) {
      const cle = t.machine + "/" + t.nom;
      // La ferme croit savoir s'il est verrouillé (elle se trompe parfois) : un changement fait seulement relire la capture
      if (typeof t.verrouille === "boolean" && etat.verrouAvant[cle] !== undefined && etat.verrouAvant[cle] !== t.verrouille) setTimeout(() => lireVignette(t.machine, t.nom), 1200);
      etat.verrouAvant[cle] = t.verrouille;
    }
    pousserRaccourci();
    for (const m of etat.flotte) if (m.ok && !m.retard) { etat.vuOk[m.machine] = Date.now(); if (etat.redemarrages[m.machine] && Date.now() - etat.redemarrages[m.machine] > 3000) { delete etat.redemarrages[m.machine]; delete etat.allumages[m.machine]; } if (Date.now() - (etat.extinctions[m.machine] || 0) > 60000) delete etat.extinctions[m.machine]; } verifierNotifications(); if (etat.vue === "tel") ouvrirDirect(); if (etat.vue === "flotte" && etat.directCartes) telephones(etat.machine).filter((t) => t.etat === "prêt").slice(0, 12).forEach((t) => ouvrirDirect(t)); } catch (e) { toast(String(e)); }
  lireFlotte.enCours = false; if (lireFlotte.n <= 2) trace("flotte reçue " + lireFlotte.n);
  rendre();
  // une machine pas encore lue : redemandé vite, pour la montrer dès qu'elle répond
  if (etat.flotte.some((m) => m.attente)) { clearTimeout(lireFlotte.suite); lireFlotte.suite = setTimeout(lireFlotte, 250); }
}
// Les pages qui dépendent de toutes les machines (mise en route, essais) : attend que chacune ait répondu
async function lireFlotteEntiere() {
  for (let i = 0; i < 40; i++) {
    await lireFlotte();
    if (etat.lu && !etat.flotte.some((m) => m.attente)) return;
    await new Promise((r) => setTimeout(r, 300));
  }
}
// ----- Connexion par identifiant Apple (comme Xcode) : équipes, abonnement, certificat, iPhones, profil
etat.aid = { etat: null, equipes: null, certificats: null, occupe: "", erreur: "" };
// Dernières équipes et certificats lus chez Apple, gardés pour s'afficher tout de suite au prochain lancement
// (la lecture chez Apple prend quelques secondes) ; rafraîchis en arrière-plan. Rien de secret dedans.
const CACHE_AID = "scx-aid-dernier";
function aidDepuisCache() {
  try {
    const c = JSON.parse(localStorage.getItem(CACHE_AID) || "null");
    if (c && etat.aid.etat?.email && c.email === etat.aid.etat.email && c.equipe === (etat.aid.etat.equipe || null)) {
      etat.aid.equipes ||= c.equipes; etat.aid.certificats ||= c.certificats;
    }
  } catch {}
}
async function lireAid(tout = true) {
  if (!tauri) return;
  try { etat.aid.etat = await invoke("apple_id_etat"); } catch {}
  if (etat.aid.etat?.connecte) aidDepuisCache(); else localStorage.removeItem(CACHE_AID);
  if (tout && etat.aid.etat?.connecte) {
    try {
      etat.aid.equipes = await invoke("apple_id_equipes"); etat.aid.erreur = "";
      const eqs = etat.aid.equipes?.equipes || [];
      if (!etat.aid.etat.equipe && eqs.length === 1) {
        // une seule équipe : choisie d'office
        await invoke("apple_id_choisir_equipe", { id: eqs[0].id });
        etat.aid.etat = await invoke("apple_id_etat");
        etat.aid.equipes = await invoke("apple_id_equipes");
      }
      etat.aid.certificats = etat.aid.etat.equipe ? await invoke("apple_id_certificats") : null;
      localStorage.setItem(CACHE_AID, JSON.stringify({ email: etat.aid.etat.email, equipe: etat.aid.etat.equipe || null,
        equipes: etat.aid.equipes, certificats: etat.aid.certificats }));
    } catch (e) { etat.aid.erreur = String(e); }
  }
  rendre();
}
const aidPossible = () => etat.aid.etat?.possible !== false;
function blocIdentifiantApple(assistant = false) {
  const a = etat.aid, e = a.etat, occ = (k) => a.occupe === k;
  const tourne = (k, icone) => occ(k) ? ic("relance", "tourne") : ic(icone);
  if (!a.lu) { a.lu = true; setTimeout(lireAid); }
  if (!aidPossible())
    return `<div class="panneau aid"><div class="t">${ic("cle")}Identifiant Apple<span class="droite">Mac seulement</span></div>
      <p class="aide-aid">La connexion par e-mail et mot de passe n'existe que dans l'app Mac. Ici, utilise une clé d'API App Store Connect (compte développeur payant).</p></div>`;
  if (assistant && !e?.connecte) {
    return `<form id="aid-connexion" class="aid-vertical">
      <div class="champ"><label>Identifiant Apple</label><input name="email" type="email" autocomplete="username" placeholder="nom@exemple.com" spellcheck="false" required ${a.occupe ? "readonly" : ""}></div>
      <div class="champ"><label>Mot de passe</label><div class="mdp"><input name="mdp" type="password" autocomplete="current-password" required ${a.occupe ? "readonly" : ""}>
        <button type="button" class="voir-mdp" data-voir-mdp title="Afficher le mot de passe" tabindex="-1">${ic("oeil_ouvert")}</button></div></div>
      ${a.erreur ? `<div class="bandeau bad">${ic("alerte")}<span>${esc(a.erreur)}</span></div>` : ""}
      <button class="btn prim" type="submit" ${a.occupe ? "disabled" : ""}>${occ("connexion") ? ic("relance", "tourne") + (a.attente2fa ? "En attente du code…" : "Connexion à Apple…") : "Se connecter"}</button>
      <p class="aide-aid">${ic("cadenas")}Le mot de passe va directement chez Apple, il n'est jamais enregistré. Apple demandera ensuite un code de vérification.</p></form>`;
  }
  let h = `<div class="panneau aid"><div class="t">${ic("cle")}Identifiant Apple<span class="droite">${e?.connecte ? esc(e.email) : "comme dans Xcode"}</span></div>`;
  if (!e?.connecte) {
    return h + `<form id="aid-connexion" class="aid-form">
      <input name="email" type="email" autocomplete="username" placeholder="Identifiant Apple (e-mail)" required>
      <input name="mdp" type="password" autocomplete="current-password" placeholder="Mot de passe" required>
      <button class="btn bleu" type="submit" ${a.occupe ? "disabled" : ""}>${tourne("connexion", "ouvert")}Se connecter</button></form>
      <p class="aide-aid">Le mot de passe part directement chez Apple et n'est jamais enregistré. Apple demandera ensuite le code à deux facteurs. La session reste dans le trousseau de ce Mac.</p>${a.erreur ? `<p class="erreur-aid">${esc(a.erreur)}</p>` : ""}</div>`;
  }
  h += `<div class="aid-barre"><button class="btn petit" data-aid="relire">${tourne("relire", "relance")}Actualiser</button><button class="btn petit" data-aid="deconnecter">Se déconnecter</button></div>`;
  if (a.erreur) h += `<p class="erreur-aid">${esc(a.erreur)}</p>`;
  const eq = a.equipes?.equipes;
  if (!eq) return h + `<div class="vide">${a.erreur ? "" : "Lecture des équipes…"}</div></div>`;
  h += `<div class="sous-t">Équipe</div><div class="lignes">` + (eq.length ? eq.map((t) => `<div class="aid-equipe ${t.choisie ? "choisie" : ""}" data-aid-equipe="${esc(t.id)}">
      <span class="rond">${t.choisie ? ic("coche") : ""}</span><b>${esc(t.nom || t.id)}</b><span class="muet">${esc(t.id)}</span>
      <span class="pastille ${t.payant ? "ok" : "warn"}">${t.payant ? "abonnement actif" : "gratuite · profils de 7 jours"}</span>
      ${t.adhesions?.find((m) => m.expire) ? `<span class="d">jusqu'au ${new Date(t.adhesions.find((m) => m.expire).expire * 1000).toLocaleDateString("fr-FR")}</span>` : ""}</div>`).join("")
    : `<div class="vide">Aucune équipe : ce compte n'a pas accès au développement.</div>`) + `</div>`;
  if (!e.equipe) return h + `<p class="aide-aid">Choisis l'équipe à utiliser.</p></div>`;
  const c = a.certificats;
  h += `<div class="sous-t">Certificat de signature</div>`;
  if (!c) h += `<div class="vide">Lecture des certificats…</div>`;
  else {
    h += `<div class="lignes">` + (c.certificats.length ? c.certificats.map((x) => `<div><span>${esc(x.nom || "Apple Development")}</span><span class="muet">${esc(x.machine || "")}</span>
        ${x.local ? `<span class="pastille ok">clé sur ce Mac</span>` : `<span class="pastille neutre">clé ailleurs</span>`}
        ${x.expire ? `<span class="d">expire le ${new Date(x.expire * 1000).toLocaleDateString("fr-FR")}</span>` : ""}</div>`).join("") : `<div class="vide">Aucun certificat de développement.</div>`) + `</div>`;
    if (!c.cle_locale) h += `<div class="aid-barre"><span class="aide-aid">Un certificat ne sert que là où est sa clé : ios-scrcpy en crée un pour ce Mac.</span>
      <button class="btn bleu" data-aid="certificat" ${a.occupe ? "disabled" : ""}>${tourne("certificat", "plus")}Créer le certificat de ce Mac</button></div>`;
  }
  const tels = telephones().filter((t) => t.udid);
  h += `<div class="sous-t">iPhones et profil de WDA</div><div class="aid-barre"><span class="aide-aid">${tels.length} iPhone(s) dans la flotte : inscrits dans l'équipe s'il le faut, puis le profil de WDA est refait.</span>
    <button class="btn bleu" data-aid="profil" ${a.occupe || !c?.cle_locale ? "disabled" : ""}>${tourne("profil", "fichier")}Inscrire et faire le profil</button></div>`;
  if (a.profil) h += `<p class="aide-aid ok">Profil « ${esc(a.profil.nom)} » (${esc(a.profil.identifiant)}), valable jusqu'au ${new Date(a.profil.expire * 1000).toLocaleDateString("fr-FR")}.</p>`;
  return h + `</div>`;
}
// Mise en route, connecté : trois lignes à cocher (équipe, certificat de ce Mac, profil de WDA)
function blocAidAssistant() {
  const a = etat.aid, e = a.etat || {}, occ = (k) => a.occupe === k;
  const eqs = a.equipes?.equipes, c = a.certificats, tels = telephones().filter((t) => t.udid);
  const equipe = eqs?.find((t) => t.choisie);
  const ligne = (fait, attente, titre, detail, action = "") => `<div class="aid-ligne ${fait ? "fait" : ""}">
    <span class="coche ${fait ? "ok" : ""}">${fait ? ic("coche") : attente ? ic("relance", "tourne") : ""}</span>
    <div class="txt"><b>${titre}</b><small>${detail}</small></div>${action}</div>`;
  let h = `<p class="aid-compte">Connecté en tant que <b>${esc(e.email || "")}</b> · <a data-aid="deconnecter">Se déconnecter</a></p><div class="encadre aid-etapes">`;
  // 1. équipe
  if (!eqs) h += ligne(false, true, "Équipe", a.erreur ? esc(a.erreur) : "lecture des équipes…");
  else if (!eqs.length) h += ligne(false, false, "Équipe", "ce compte n'a accès à aucune équipe de développement");
  else if (equipe) h += ligne(true, false, "Équipe", `${esc(equipe.nom || equipe.id)} · ${equipe.payant ? "abonnement actif" : "gratuite, profils de 7 jours"}`,
    eqs.length > 1 ? `<button class="btn petit" data-aid-changer-equipe>Changer</button>` : "");
  else h += ligne(false, false, "Équipe", "choisis celle à utiliser") + `<div class="aid-choix">${eqs.map((t) =>
    `<button class="btn petit" data-aid-equipe="${esc(t.id)}">${esc(t.nom || t.id)}${t.payant ? "" : " (gratuite)"}</button>`).join("")}</div>`;
  // 2. certificat
  const certOk = !!c?.cle_locale;
  h += !equipe ? ligne(false, false, "Certificat de ce Mac", "après l'équipe")
    : !c ? ligne(false, true, "Certificat de ce Mac", "lecture des certificats…")
    : certOk ? ligne(true, false, "Certificat de ce Mac", "créé, sa clé est sur ce Mac")
    : ligne(false, occ("certificat"), "Certificat de ce Mac", c.certificats.length
      ? `${c.certificats.length === 1 ? "un certificat existe" : c.certificats.length + " certificats existent"} chez Apple, mais sa clé privée n'est pas sur ce Mac : il faut le tien`
      : "sert à signer WDA ; sa clé reste sur ce Mac",
      `<button class="btn petit bleu" data-aid="certificat" ${a.occupe ? "disabled" : ""}>${occ("certificat") ? "Création…" : "Créer"}</button>`);
  h += `</div>`;
  if (a.erreur && eqs) h += `<div class="bandeau bad">${ic("alerte")}<span>${esc(a.erreur)}</span></div>`;
  return h;
}
document.addEventListener("click", async (e) => {
  if (!e.target.closest("[data-aid-changer-equipe]")) return;
  e.preventDefault();
  (etat.aid.equipes?.equipes || []).forEach((t) => { t.choisie = false; });
  rendre();
}, true);
// Double authentification : Apple demande un code, l'app ouvre une fenêtre
function fenetre2fa(d) {
  document.querySelector(".modale-2fa")?.remove();
  etat.aid.attente2fa = true; rendre();
  const sms = (d.numeros || []).map(([id, n]) => `<a data-2fa-sms="${id}">Recevoir par SMS (${esc(n)})</a>`).join("");
  document.body.insertAdjacentHTML("beforeend", `<div class="modale-2fa"><form class="boite-2fa" autocomplete="off">
    <div class="t">${ic("cadenas")}<b>Code de vérification</b></div>
    <p>${d.sms ? "Tape le code à 6 chiffres reçu par SMS." : "Tape le code à 6 chiffres affiché sur ton iPhone ou ton Mac."}</p>
    ${d.erreur ? `<div class="bandeau bad">${ic("alerte")}<span>${esc(d.erreur)}</span></div>` : ""}
    <input name="code" inputmode="numeric" autocomplete="one-time-code" maxlength="6" pattern="[0-9]{6}" required>
    <div class="liens-2fa"><a data-2fa="appareils">Renvoyer sur mes appareils</a>${sms}</div>
    <div class="actions-2fa"><button class="btn" type="button" data-2fa="annuler">Annuler</button><button class="btn prim" type="submit">Valider</button></div></form></div>`);
  const champ = document.querySelector(".boite-2fa input");
  champ.addEventListener("input", () => { champ.value = champ.value.replace(/\D/g, "").slice(0, 6); if (champ.value.length === 6) champ.form.requestSubmit(); });
  requestAnimationFrame(() => champ.focus());
}
async function repondre2fa(reponse) {
  document.querySelector(".modale-2fa")?.remove();
  try { await invoke("apple_id_2fa", { reponse }); } catch (e) { toast(String(e), 6000); }
}
tauri?.event?.listen("apple_2fa", (ev) => fenetre2fa(ev.payload || {}));
document.addEventListener("submit", async (e) => {
  if (e.target.matches(".boite-2fa")) { e.preventDefault(); const code = e.target.code.value.trim(); if (code) repondre2fa({ type: "code", code }); return; }
  if (!e.target.matches("#aid-connexion")) return;
  e.preventDefault();
  const f = e.target, email = f.email.value.trim(), mdp = f.mdp.value;
  if (etat.aid.occupe) return;
  document.activeElement?.blur(); // sinon le rendu attend la fin de la saisie : aucun chargement visible
  etat.aid.occupe = "connexion"; etat.aid.erreur = ""; etat.aid.attente2fa = false; rendre();
  let ok = false;
  try { await invoke("apple_id_connecter", { email, motDePasse: mdp }); ok = true; toast("Connecté à Apple"); }
  catch (err) { etat.aid.erreur = String(err); }
  document.querySelector(".modale-2fa")?.remove();
  etat.aid.occupe = ""; etat.aid.attente2fa = false;
  if (ok) { const champ = document.querySelector('#aid-connexion input[name="mdp"]'); if (champ) champ.value = ""; }
  await lireAid();
}, true);
document.addEventListener("click", async (e) => {
  const d = e.target.closest("[data-2fa], [data-2fa-sms]");
  if (d) { e.preventDefault(); return repondre2fa(d.hasAttribute("data-2fa-sms") ? { type: "sms", numero: +d.getAttribute("data-2fa-sms") } : d.getAttribute("data-2fa") === "appareils" ? { type: "appareils" } : { type: "annuler" }); }
  const q = e.target.closest("[data-aid-equipe]");
  if (q) {
    if (etat.aid.occupe) return;
    etat.aid.occupe = "equipe"; q.classList.add("occupe"); q.insertAdjacentHTML("beforeend", ic("relance", "tourne"));
    try { await invoke("apple_id_choisir_equipe", { id: q.dataset.aidEquipe }); toast("Équipe choisie"); } catch (err) { toast(String(err), 6000); }
    etat.aid.occupe = ""; etat.aid.certificats = null; return lireAid();
  }
  const b = e.target.closest("[data-aid]");
  if (!b || b.disabled) return;
  const action = b.dataset.aid;
  etat.aid.occupe = action; rendre();
  try {
    if (action === "deconnecter") { await invoke("apple_id_deconnecter"); etat.aid = { etat: null, equipes: null, certificats: null, occupe: "", erreur: "" }; }
    else if (action === "certificat") { await invoke("apple_id_creer_certificat"); toast("Certificat créé pour ce Mac"); if (etat.aid.certificats) etat.aid.certificats.cle_locale = true; }
    else if (action === "profil") {
      const iphones = telephones().filter((t) => t.udid).map((t) => [t.udid, t.nom]);
      const r = await invoke("apple_id_inscrire_et_profil", { iphones });
      etat.aid.profil = r.profil;
      toast(`${r.ajouts} iPhone(s) inscrit(s), profil de WDA refait`, 6000);
    }
  } catch (err) { etat.aid.erreur = String(err); }
  etat.aid.occupe = ""; await lireAid(); lireOutils();
});

async function lireApple(force) {
  if (!force && Date.now() - etat.appleLu < 60000) return;
  etat.appleLu = Date.now();
  try { etat.apple = await invoke("apple"); etat.appleErreur = null; } catch (e) { etat.appleErreur = String(e); }
  rendre();
}
async function lireOutils() {
  try { etat.outils = await invoke("outils"); } catch (e) { /* hors de l'app */ }
  rendre();
}
async function lireInfos() {
  const t = trouverTel(etat.machine, etat.tel);
  if (!t || t.etat !== "prêt") return;
  try { etat.infos[t.machine + "/" + t.nom] = await invoke("infos", { machine: t.machine, tel: t.nom }); rendre(); } catch (e) { /* session occupée */ }
}
// La page de session intégrée dit son état (connexion, flux coupé…) : un voile discret sur l'écran.
let gardeImage = null, gardeVeille = null;
function marquerSombre(sombre, t = trouverTel(etat.machine, etat.tel)) {
  if (!t) return;
  const cle = t.machine + "/" + t.nom;
  if (sombre && Date.now() - (etat.allumeA[cle] || 0) < 8000) return;
  if (etat.sombre[cle] === sombre) return;
  etat.sombre[cle] = sombre;
  if (etat.vignettes[cle]) etat.vignettes[cle].sombre = sombre;
  rendre();
}
// Le cliché de la carte reste sur la fiche jusqu'à la première image du direct, puis s'efface en fondu
function retirerCliche() {
  const c = document.querySelector(".cadre .cliche");
  if (!c) return;
  const t = trouverTel(etat.machine, etat.tel);
  if (t) delete etat.cliches[t.machine + "/" + t.nom];
  c.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 180 }).onfinish = () => c.remove();
}
function etatEcran(attente, panne, eteint = false) {
  if (eteint) retirerCliche();
  const voile = document.querySelector(".cadre .voile"), bloc = document.querySelector(".cadre .panne");
  if (!voile || !bloc) return;
  const veille = document.querySelector(".cadre .eteint-direct");
  const tf = trouverTel(etat.machine, etat.tel);
  // affichage permanent : pas de voile « Écran éteint », l'image de l'iPhone se dessine telle quelle
  if (veille) veille.hidden = !eteint || !!(tf && aAffichagePermanent((tf.mesures || {}).modele));
  clearTimeout(gardeVeille);
  if (eteint) { voile.hidden = true; bloc.hidden = true; clearTimeout(gardeImage); return marquerSombre(true); }
  voile.hidden = !attente || !!panne;
  if (attente) voile.querySelector(".texte").textContent = attente;
  bloc.hidden = !panne;
  if (panne) { bloc.querySelector("b").textContent = panne.titre; bloc.querySelector("p").textContent = panne.detail || ""; }
  clearTimeout(gardeImage);
  // Aucune image 10 s après une attente : on le dit au lieu de tourner sans fin.
  // Pas d'image 5 s après une attente : on recharge une fois sans rien dire (le 1er chargement reste parfois
  // muet, un 2e passe) ; toujours rien 8 s plus tard, on le dit au lieu de tourner sans fin.
  if (attente && !panne) gardeImage = setTimeout(() => {
    const f = ecranFiche();
    if (f && !f.dataset.relance) { f.dataset.relance = "1"; rechargerEcranFiche(f); etatEcran(attente, null); return; }
    etatEcran(null, { titre: "Pas d'image de l'iPhone", detail: "Rien reçu depuis 13 s. Réessaie, ou redémarre WDA si ça persiste." });
  }, ecranFiche()?.dataset.relance ? 8000 : 5000);
  if (!attente && !panne) { const f = ecranFiche(); if (f) delete f.dataset.relance; }
}
const T0 = performance.now();
const trace = (m) => { try { invoke("trace_ui", { texte: ((performance.now() - T0) / 1000).toFixed(2) + "s " + m }); } catch {} };
// Direct d'une carte resté sans première image (session relancée pendant l'ouverture, tunnel pas encore prêt) :
// rechargé vite au lieu de rester sur « Connexion à l'écran… »
setInterval(async () => {
  if (etat.vue !== "flotte" || document.hidden) return;
  for (const carte of document.querySelectorAll(".tel[data-tel]")) {
    if (!carte.querySelector("iframe.vu")) continue;
    const src = await clicheCarte(carte), cle = carte.dataset.m + "/" + carte.dataset.tel;
    if (src) etat.vignettes[cle] = { ...(etat.vignettes[cle] || {}), src };
  }
}, 4000);
// Cartes hors de la fenêtre : leur page le sait et passe en vignette (~1 i/s), comme Octo met en veille le décodage
// des tuiles qu'on ne voit pas. 19 cartes en direct à pleine cadence saturaient le Mac (2026-12-14).
const carteVue = new WeakMap();
const direCarteVue = (f) => { try { f.contentWindow?.postMessage({ scx_carte_vue: carteVue.get(f) !== false }, "*"); } catch (_) {} };
const observateurCartes = typeof IntersectionObserver === "undefined" ? null : new IntersectionObserver((entrees) => {
  for (const e of entrees) {
    const vue = e.isIntersecting;
    if (carteVue.get(e.target) === vue) continue;
    carteVue.set(e.target, vue);
    direCarteVue(e.target);
  }
}, { rootMargin: "200px" });
const cartesSuivies = new WeakSet();
setInterval(() => {
  if (!observateurCartes) return;
  for (const f of document.querySelectorAll(".tel iframe")) {
    if (cartesSuivies.has(f)) continue;
    cartesSuivies.add(f);
    observateurCartes.observe(f);
    f.addEventListener("load", () => direCarteVue(f)); // page rechargée : elle repart en « vue », on lui redit
  }
}, 1000);
const depuisCadre = new WeakMap();
setInterval(() => {
  const tv = etat.vue === "tel" ? trouverTel(etat.machine, etat.tel) : null;
  const fiche = tv && !["coredevice", "quicktime"].includes(tv.video) ? [...document.querySelectorAll(".cadre iframe[data-url]:not([data-image])")] : [];
  for (const f of [...document.querySelectorAll(".tel:not([data-hors]) iframe[data-url]:not(.vu)"), ...fiche]) {
    const d = depuisCadre.get(f);
    if (!d) { depuisCadre.set(f, { t: Date.now(), n: 0 }); continue; }
    // une première image arrive d'habitude en moins d'une demi-seconde : rechargé à 2,5 s, puis 5 s, puis 10 s
    if (Date.now() - d.t > Math.min(10000, 2500 * 2 ** d.n)) { d.t = Date.now(); d.n++; trace("rechargé " + f.closest(".tel")?.dataset.tel); f.src = f.dataset.url; }
  }
}, 1000);
window.addEventListener("message", (e) => {
  if (!e.data) return;
  if (e.data.scx_palette) return paletteDepuisEcran(false);
  const carte = [...document.querySelectorAll(".tel iframe")].find((f) => f.contentWindow === e.source)?.closest(".tel");
  if (carte) {
    if (e.data.scx_flux) trace("flux " + e.data.scx_flux + " " + carte.dataset.tel);
    // Le direct voit l'écran changer (allumé ↔ éteint) avant la capture suivante : on la relit tout de suite
    // (la capture de WDA reste juge : le direct se trompe sur un écran figé), 5 s au plus souvent par carte
    if (typeof e.data.scx_sombre === "boolean") {
      const cle = carte.dataset.m + "/" + carte.dataset.tel, v = etat.vignettes[cle];
      etat.sombreDirect[cle] = e.data.scx_sombre;
      // hors WDA, le direct est seul juge : on l'applique tout de suite
      if (sombreDuDirect(cle) !== null && v && v.sombre !== e.data.scx_sombre && !(e.data.scx_sombre && Date.now() - (etat.allumeA[cle] || 0) < 8000)) {
        v.sombre = e.data.scx_sombre; etat.sombre[cle] = e.data.scx_sombre; rendre();
      } else if (v && v.sombre !== e.data.scx_sombre && Date.now() - (etat.relueSombre[cle] || 0) > 5000) {
        etat.relueSombre[cle] = Date.now();
        lireVignette(carte.dataset.m, carte.dataset.tel);
      }
    }
    // première image du direct de la carte : il passe devant la capture
    if (e.data.scx_image) {
      const f = [...carte.querySelectorAll("iframe")].find((x) => x.contentWindow === e.source), cle = carte.dataset.m + "/" + carte.dataset.tel;
      trace("image " + cle);
      if (f && !f.classList.contains("vu")) { etat.vuCarte[cle] = f.dataset.url; f.classList.add("vu"); carte.querySelector(".attente-carte")?.remove(); }
    }
    if (e.data.scx_menu) {
      premierPlan();
      const f = [...carte.querySelectorAll("iframe")].find((x) => x.contentWindow === e.source), r = f.getBoundingClientRect();
      const k = r.width / (f.offsetWidth || r.width); // coordonnées de la page de la vignette ramenées à la fenêtre
      ouvrirMenu(r.left + e.data.scx_menu.x * k, r.top + e.data.scx_menu.y * k, trouverTel(carte.dataset.m, carte.dataset.tel));
    }
    return;
  }
  messageFiche(e.data, e.source);
});
// ── L'écran de la fiche dans une vue web séparée (app de bureau) ──
// Dans une iframe, la page de la session partageait le fil de l'interface : chaque mise à jour de l'app retardait
// ses images, et les grands écrans (iPhone 12 : 1136×2464 à 50 i/s) saccadaient au ralenti. La même page dans une
// fenêtre à part est fluide (essayé). La vue séparée est posée sur la place de l'écran, suivie à chaque image
// d'animation ; elle est mise hors de la fenêtre (sans s'arrêter) tant qu'un voile de la fiche (connexion, panne,
// écran éteint, cliché) ou un menu, une fenêtre de l'app la couvrirait : une vue native passe devant tout le HTML.
function fermerVueEcran() {
  if (!vueEcran.ouverte) return;
  Object.assign(vueEcran, { url: "", ouverte: false, cle: "", image: false, coin: -1, montree: false });
  invoke("ecran_fermer").catch(() => {});
}
function rechargerEcranFiche(f) {
  if (f.tagName === "IFRAME") f.src = f.dataset.url;
  else fermerVueEcran(); // rouverte à l'image d'animation suivante
}
function messageVue(m) { if (vueEcran.ouverte) invoke("ecran_message", { message: m }).catch(() => {}); }
function clicheVue() {
  if (!vueEcran.ouverte || !vueEcran.image) return Promise.resolve(null);
  return new Promise((ok) => {
    const fin = setTimeout(() => { vueEcran.attenteCliche = null; ok(null); }, 300);
    vueEcran.attenteCliche = (src) => { clearTimeout(fin); ok(src); };
    messageVue({ scx_cliche: true });
  });
}
// un menu, une fenêtre ou le bord de la fenêtre cache-t-il la place de l'écran ?
function placeCouverte(p, r) {
  const vitre = p.closest(".vitre");
  for (const [fx, fy] of [[0.5, 0.5], [0.08, 0.06], [0.92, 0.06], [0.08, 0.94], [0.92, 0.94]]) {
    const x = r.left + r.width * fx, y = r.top + r.height * fy;
    if (x < 0 || y < 0 || x > innerWidth || y > innerHeight) return true;
    const h = document.elementFromPoint(x, y);
    if (!h || !vitre.contains(h)) return true;
  }
  return false;
}
function placerVueEcran() {
  requestAnimationFrame(placerVueEcran);
  const p = etat.vue === "tel" ? document.querySelector(".cadre .place-ecran") : null;
  if (!p || !p.dataset.url) return fermerVueEcran();
  if (p.dataset.url !== vueEcran.url) Object.assign(vueEcran, { url: p.dataset.url, image: false, coin: -1, depuis: performance.now() });
  const vitre = p.closest(".vitre"), r = p.getBoundingClientRect();
  // couverte par un menu ou une fenêtre de l'app : hors de la fenêtre (une vue native passe devant tout le HTML,
  // et elle prendrait les clics). Sinon en place, transparente tant que sa première image n'est pas là ou qu'un
  // voile de la fiche doit se voir : déjà peinte quand elle apparaît (plus d'écran noir entre cliché et direct).
  const couverte = placeCouverte(p, r);
  // sa première image, ou 1,2 s au plus (si le message de la page se perdait, la fiche restait noire)
  const visible = (vueEcran.image || performance.now() - vueEcran.depuis > 1200) && !vitre.querySelector(".voile:not([hidden]), .panne:not([hidden]), .eteint-direct:not([hidden])");
  const x = couverte ? -20000 : Math.round(r.left * 2) / 2, y = couverte ? 0 : Math.round(r.top * 2) / 2;
  const l = Math.round(r.width * 2) / 2, h = Math.round(r.height * 2) / 2;
  // les coins de la vue native suivent ceux de la vitre (sinon ses coins noirs dépassent de l'arrondi)
  const coin = parseFloat(getComputedStyle(vitre).borderTopLeftRadius) || 0;
  const cle = [p.dataset.url, x, y, l, h, coin, visible].join("|");
  if (cle !== vueEcran.cle) {
    vueEcran.cle = cle; vueEcran.ouverte = true;
    invoke("ecran_placer", { url: p.dataset.url, x, y, l, h, coin, visible })
      .then(() => {
        if (visible && !vueEcran.montree) messageVue({ scx_repeindre: true });
        vueEcran.montree = visible;
        if (visible && !couverte) setTimeout(retirerCliche, 80);
      })
      .catch((err) => { vueEcran.cle = ""; trace("vue de l'écran : " + err); });
  }
  if (vueEcran.image && vueEcran.coin !== 0) { vueEcran.coin = 0; messageVue({ scx_coin: 0 }); }
}
if (VUE_SEPAREE) {
  tauri.event.listen("scx_ecran", (ev) => messageFiche(ev.payload, "vue"));
  requestAnimationFrame(placerVueEcran);
}
// Messages de l'écran de la fiche : de son iframe (source = sa fenêtre) ou de la vue séparée (source = "vue")
function messageFiche(d, source) {
  if (!d) return;
  if (d.scx_palette) return paletteDepuisEcran(source === "vue");
  if (d.scx_image) {
    // vue séparée : le cliché part quand elle se montre (placerVueEcran)
    if (source === "vue") { vueEcran.image = true; return; }
    const f = document.querySelector(".cadre iframe"); if (f && f.contentWindow === source) f.dataset.image = "1";
    return retirerCliche();
  }
  if (d.scx_cliche && source === "vue") { const f = vueEcran.attenteCliche; vueEcran.attenteCliche = null; if (f) f(d.scx_cliche); return; }
  if (d.scx_erreur) { retirerCliche(); return etatEcran(null, d.scx_erreur); }
  // Flux ouvert mais toujours rien 1,5 s plus tard : l'écran est éteint (pas une panne)
  if (d.scx_flux === "ouvert") {
    clearTimeout(gardeImage); clearTimeout(gardeVeille);
    // Seuls CoreDevice et QuickTime se taisent quand l'écran est éteint ; WDA se tait aussi quand l'écran ne bouge pas
    const tv = trouverTel(etat.machine, etat.tel);
    if (!tv || !["coredevice", "quicktime"].includes(tv.video)) return;
    gardeVeille = setTimeout(() => { const v = document.querySelector(".cadre .voile"); if (v && !v.hidden) etatEcran(null, null, true); }, 1500);
    return;
  }
  if (typeof d.scx_sombre === "boolean") {
    const tv = trouverTel(etat.machine, etat.tel);
    if (tv) etat.sombreDirect[tv.machine + "/" + tv.nom] = d.scx_sombre;
    return marquerSombre(d.scx_sombre);
  }
  if (typeof d.scx_etat !== "string") return;
  const t = d.scx_etat.trim();
  etatEcran(t ? t.replace(/^Flux vidéo coupé, reconnexion…$/, "Reconnexion…") : null, null);
}

// Clic droit : le menu d'un iPhone sur sa carte, rien ailleurs (pas de « Reload »), sauf champs et textes à copier
document.addEventListener("click", (e) => {
  const b = e.target.closest("[data-deplier]");
  if (!b) return;
  e.preventDefault(); e.stopPropagation();
  const k = b.dataset.deplier, groupe = document.querySelector(`.sous-nav[data-groupe="${CSS.escape(k)}"]`);
  const ouvrir = !b.classList.contains("ouvert");
  ouvrir ? deplies.add(k) : deplies.delete(k); garderDeplies();
  if (navAuto === k) navAuto = null; // touché à la main : il reste comme la personne l'a mis
  b.classList.toggle("ouvert", ouvrir); groupe?.classList.toggle("ouvert", ouvrir);
  // le fond de l'entrée active suit pendant l'animation, puis le menu est redessiné à l'état voulu
  navFige = Date.now() + 320;
  // la surbrillance va vers sa nouvelle cible (la machine si l'iPhone ouvert est replié) : départ animé,
  // puis elle colle à la cible pendant que le groupe se déplie ou se replie
  const fond = document.querySelector("nav .surligne"), liens = document.getElementById("nav-liens");
  const cible = actifNav(liens);
  if (fond && cible) {
    const p = placeNav(cible);
    Object.assign(fond.style, { left: p.left + "px", width: p.width + "px", height: p.height + "px" });
    const suivre = () => {
      const q = placeNav(cible);
      fond.style.top = q.top + "px";
      if (Date.now() < navFige) requestAnimationFrame(suivre); else { navFige = 0; navAvant = q; rendreNav(); }
    };
    requestAnimationFrame(suivre);
  } else setTimeout(() => { navFige = 0; rendreNav(); }, 330);
}, true);
document.addEventListener("dblclick", (e) => {
  if (e.target.closest("#tete-tel .nom-tel")) { e.preventDefault(); editerNom(); }
});
// Clic droit sur la fenêtre pas au premier plan : macOS ne lui envoie pas les mouvements de la souris, le
// survol du menu restait figé sur sa première ligne. L'app passe au premier plan pour que le menu suive.
const premierPlan = () => { if (!document.hasFocus()) tauri?.window?.getCurrentWindow?.().setFocus().catch(() => {}); };
// Version web : le retour du navigateur (bouton ou geste de bord du téléphone) revient à la page d'avant
if (WEB) document.addEventListener("click", (e) => { if (e.target.closest("[data-deconnecter]")) window.scxWeb.deconnecter(); });
if (WEB) addEventListener("popstate", () => { if (historique.avant.length) naviguer(-1); });
// Écran tactile : un appui long sur une carte (ou une ligne d'iPhone) ouvre son menu, comme le clic droit.
// iOS ne donne pas de « contextmenu » au doigt ; ailleurs le menu du navigateur est évité (l'image de la carte).
let appuiLong = null;
document.addEventListener("pointerdown", (e) => {
  if (e.pointerType !== "touch") return;
  const carte = e.target.closest(".tel[data-tel], nav .tel-nav[data-tel]");
  if (!carte) return;
  clearTimeout(appuiLong?.minute);
  appuiLong = { x: e.clientX, y: e.clientY, fait: false };
  appuiLong.minute = setTimeout(() => {
    appuiLong.fait = true;
    navigator.vibrate?.(10);
    ouvrirMenu(appuiLong.x, appuiLong.y, trouverTel(carte.dataset.m, carte.dataset.tel));
  }, 480);
});
document.addEventListener("pointermove", (e) => {
  if (appuiLong && !appuiLong.fait && Math.hypot(e.clientX - appuiLong.x, e.clientY - appuiLong.y) > 10) { clearTimeout(appuiLong.minute); appuiLong = null; }
});
for (const t of ["pointerup", "pointercancel"]) document.addEventListener(t, () => { if (appuiLong && !appuiLong.fait) { clearTimeout(appuiLong.minute); appuiLong = null; } });
// le clic qui suit un appui long n'ouvre pas la fiche
document.addEventListener("click", (e) => { if (appuiLong?.fait) { appuiLong = null; e.stopPropagation(); e.preventDefault(); } }, true);
document.addEventListener("contextmenu", (e) => {
  if (appuiLong) { e.preventDefault(); return; }
  if (e.target.closest("input, textarea, .selectionnable")) return;
  e.preventDefault();
  premierPlan();
  const carte = e.target.closest(".tel[data-tel], nav .tel-nav[data-tel]"); // carte de la flotte ou ligne du menu de gauche
  if (carte) return ouvrirMenu(e.clientX, e.clientY, trouverTel(carte.dataset.m, carte.dataset.tel));
  const lienM = e.target.closest("nav [data-machine]");
  if (lienM) ouvrirMenuServeur(e.clientX, e.clientY, lienM.dataset.machine);
});
// Signer un iPhone pas encore couvert par WDA : inscription chez Apple (jusqu'à 72 h), puis re-signature de WDA ;
// il tourne en CoreDevice ou en captures en attendant, puis repart tout seul en WDA
async function signerTel(t) {
  if (!(await confirmer({ titre: `Signer ${t.nom} ?`, texte: "L'iPhone est inscrit au compte Apple, puis WDA est re-signé pour lui. Apple peut mettre jusqu'à 72 h ; en attendant il reste utilisable en CoreDevice (ou en captures avant iOS 27), puis il passe tout seul en WDA.", bouton: "Signer" }))) return;
  const cle = t.machine + "/" + t.nom + "signer";
  etat.occupe[cle] = true; rendre();
  try { const r = await invoke("signer_tel", { machine: t.machine, tel: t.nom }); toast(r.message || "Signature lancée"); }
  catch (e) { etat.occupe[cle] = false; rendre(); toast(String(e), 7000); }
  relireApres(t.machine, t.nom);
}
// « Mettre à jour WDA » : la session l'installe à part et le relance ; l'avancement s'affiche sur l'image
async function majWda(t) {
  try { const r = await invoke("outil_tel", { machine: t.machine, tel: t.nom, op: "maj_wda", params: {} }); toast(`${t.nom} : ${r.message || "mise à jour de WDA lancée"}`, 6000); }
  catch (e) { toast(String(e), 8000); }
  relireApres(t.machine, t.nom);
}
// Clic droit sur un serveur du menu de gauche : la ferme, l'USB, le serveur lui-même
function ouvrirMenuServeur(x, y, nom) {
  fermerMenu();
  const m = etat.flotte.find((x) => x.machine === nom);
  if (!m) return;
  const tels = telephones(nom), prets = tels.filter((t) => t.etat === "prêt").length;
  const item = (action, icone, texte, actif = true, cls = "") => `<button data-serveur="${action}" class="${cls}" ${actif ? "" : "disabled"}>${ic(icone)}<span>${texte}</span></button>`;
  const eteint = s_eteint(m);
  const etatTexte = m.ok ? `${tels.length} iPhone${tels.length > 1 ? "s" : ""} · ${prets} prêt${prets > 1 ? "s" : ""}` : eteint ? "éteinte" : m.attente ? "connexion en cours…" : "ferme injoignable";
  let h = `<div class="menu-ctx" role="menu"><div class="tete">${esc(nom)}<small>${etatTexte}</small></div>`;
  if (eteint) {
    // éteinte : l'allumer, ou la retirer ; rien d'autre ne marche
    if (!WEB && m.hote) h += item("allumer", "power", "Allumer", !!(m.allumable || m.reveil));
    if (!(m.allumable || m.reveil)) h += `<div class="vide-menu">Allumage à distance pas activé : rallume-la avec son bouton.</div>`;
  } else {
    if (m.ok) {
      const masques = pref("masquerAttente"), nonMontes = tels.filter(enAttente).length;
      h += item("voir", "grille", "Voir ses iPhones") + (prets ? item("deverrouiller", "ouvert", "Tout déverrouiller") : "");
      if (nonMontes || masques) h += item("masquer_attente", masques ? "oeil_ouvert" : "oeil", masques ? "Montrer les iPhones non montés" : `Masquer les iPhones non montés (${nonMontes})`);
      const debranches = tels.filter((t) => t.etat === "débranché").length;
      if (debranches) h += item("retirer_debranches", "corbeille", `Retirer les iPhones débranchés (${debranches})`);
      if (prets) h += item("raccourci_tous", "fleche-bas", "Installer le raccourci sur ses iPhones", !!m.ferme?.raccourci_icloud);
      h += item("reglages", "reglages", "Réglages de la machine…");
      h += `<hr>`;
    }
    h += `<div class="titre-sec">Ferme</div>`;
    h += m.ok ? item("ferme_relancer", "relance", "Relancer la ferme") : item("ferme_demarrer", "lecture", "Démarrer la ferme");
    // Le tunnel go-ios ne sert qu'aux sessions Python (V1) : caché quand la ferme dit qu'aucune ne s'en sert (null)
    h += item("usb_relancer", "usb", "Relancer l'USB") + (m.ok && m.ferme?.tunnel_go_ios !== null ? item("tunnel_relancer", "route", "Relancer le tunnel des iPhones") : "");
    if (m.ok) h += item("ferme_arreter", "carre", "Arrêter la ferme");
    // à distance : seulement ce qui reste à faire
    if (!WEB && m.hote && m.ok && (!m.reveil || !m.par_tailscale)) {
      h += `<hr><div class="titre-sec">À distance</div>`;
      if (!m.reveil) h += item("reveil", "power", "Activer l'allumage à distance");
      if (!m.par_tailscale) h += item("tailscale", "globe", "Accès de partout (Tailscale)");
    }
  }
  if (!WEB) {
    const copies = (m.ok && m.ferme?.site ? item("lien_web", "globe", "Copier le lien web") : "") + (m.hote ? item("copier", "copier", "Copier l'adresse SSH") : "");
    if (copies) h += `<hr>` + copies;
    if (m.hote) h += `<hr>` + (eteint ? "" : item("redemarrer", "relance", "Redémarrer le serveur…", true, "danger") + item("eteindre", "power", "Éteindre le serveur…", true, "danger")) + item("supprimer", "corbeille", "Supprimer de l'app…", true, "danger");
  }
  h += `</div>`;
  document.body.insertAdjacentHTML("beforeend", h);
  const menu = document.querySelector(".menu-ctx:not(.sortie)");
  menu.dataset.serveur = nom;
  placerMenu(menu, x, y);
}
const ACTIONS_SERVEUR = {
  ferme_relancer: ["Relancer la ferme ?", "Toutes les sessions s'arrêtent, puis les iPhones redémarrent un par un (environ 10 s chacun).", "Relancer"],
  ferme_arreter: ["Arrêter la ferme ?", "Plus aucun iPhone ne sera joignable depuis l'app jusqu'au prochain démarrage.", "Arrêter"],
  usb_relancer: ["Relancer l'USB ?", "usbmuxd, le tunnel puis la ferme redémarrent : chaque iPhone est revu et repart (1 à 2 min).", "Relancer"],
  tunnel_relancer: ["Relancer le tunnel ?", "À faire quand des iPhones restent « en panne » après un rebranchement (adresse du tunnel périmée).", "Relancer"],
  redemarrer: ["Redémarrer le serveur ?", "La machine entière redémarre : ferme, USB et iPhones sont coupés 1 à 2 min.", "Redémarrer"],
  eteindre: ["Éteindre le serveur ?", "La machine s'éteint : sa ferme et ses iPhones sont coupés jusqu'à ce qu'elle soit rallumée.", "Éteindre"],
};
// Allumer une machine éteinte (Wake-on-LAN, depuis ce Mac et par son relais sur son réseau)
async function allumerMachine(nom) {
  etat.occupe["allumer:" + nom] = true; rendre();
  try { toast(await invoke("allumer_machine", { machine: nom }), 7000); etat.redemarrages[nom] = etat.allumages[nom] = Date.now(); }
  catch (e) { toast(String(e), 8000); }
  delete etat.occupe["allumer:" + nom]; rendre();
}
// Allumage à distance : Wake-on-LAN gardé au démarrage (ethtool installé s'il manque), MAC et relais retenus
async function activerReveil(nom) {
  etat.occupe["reveil:" + nom] = true; rendre();
  try {
    const r = await invoke("configurer_reveil", { machine: nom });
    toast(`Allumage à distance activé sur ${nom}${r.relais ? ` : hors de son réseau, le signal passe par ${r.relais}` : ""}. Si elle ne se rallume pas, active « Wake on LAN » dans son BIOS.`, 9000);
  } catch (e) { toast(String(e), 8000); }
  delete etat.occupe["reveil:" + nom]; await lireFlotte(); rendre();
}
// Tailscale : installé et démarré sur le serveur, connexion au compte dans le navigateur, puis l'app le joint par là
async function configurerTailscale(nom) {
  etat.occupe["tailscale:" + nom] = true; rendre();
  try {
    let r = await invoke("installer_tailscale", { machine: nom });
    if (!r.connecte && r.url) {
      ouvrirLien(r.url);
      toast(`Ajoute ${nom} à ton compte Tailscale dans le navigateur…`, 15000);
      const fin = Date.now() + 300000;
      while (!r.connecte && Date.now() < fin) { await new Promise((ok) => setTimeout(ok, 3000)); r = await invoke("tailscale_etat", { machine: nom }); }
    }
    if (!r.connecte) throw new Error(`${nom} n'est pas connectée à Tailscale`);
    toast(await invoke("passer_tailscale", { machine: nom }), 7000);
    if (!r.mac_tailscale) setTimeout(() => toast("Installe aussi Tailscale sur ce Mac pour joindre tes serveurs de partout", 12000, { texte: "Télécharger", faire: () => ouvrirLien(`https://tailscale.com/download/${WINDOWS ? "windows" : "mac"}`) }), 7200);
  } catch (e) { toast(String(e.message || e), 9000); }
  delete etat.occupe["tailscale:" + nom]; await lireFlotte(); rendre();
}
document.addEventListener("click", (e) => {
  const b = e.target.closest("[data-allumer],[data-reveil],[data-tailscale],[data-reseau-plus-tard]");
  if (!b) return;
  if (b.dataset.allumer) allumerMachine(b.dataset.allumer);
  else if (b.dataset.reveil) activerReveil(b.dataset.reveil);
  else if (b.dataset.tailscale) configurerTailscale(b.dataset.tailscale);
  else { etat.proposerReseau = null; rendre(); }
});
async function actionServeur(nom, action) {
  const m = etat.flotte.find((x) => x.machine === nom);
  if (action === "voir") return aller("flotte", { machine: nom });
  if (action === "allumer") return allumerMachine(nom);
  if (action === "reveil") return activerReveil(nom);
  if (action === "tailscale") return configurerTailscale(nom);
  if (action === "reglages") return ouvrirReglagesMachine(nom);
  if (action === "raccourci_tous") return installerRaccourciServeur(nom);
  if (action === "retirer_debranches") {
    const liste = (m.ferme.telephones || []).filter((t) => t.etat === "débranché");
    const ok = await confirmer({ titre: `Retirer ${liste.length} iPhone${liste.length > 1 ? "s" : ""} débranché${liste.length > 1 ? "s" : ""} de ${nom} ?`,
      texte: `${liste.map((t) => t.nom).join(", ")}. La ferme les oublie ; rien n'est effacé sur les iPhones. Rebranchés, ils reviendront comme de nouveaux iPhones.`, bouton: "Retirer" });
    if (!ok) return;
    let faits = 0;
    for (const t of liste) { try { await invoke("retirer_tel", { machine: nom, tel: t.nom }); faits++; } catch (e) { toast(`${t.nom} : ${e}`, 6000); } }
    toast(`${faits} iPhone${faits > 1 ? "s" : ""} retiré${faits > 1 ? "s" : ""} de ${nom}`);
    await lireFlotte(); return rendre();
  }
  if (action === "masquer_attente") { await garderImagesCartes(); localStorage.setItem("pref:masquerAttente", pref("masquerAttente") ? "non" : "oui"); return rendre(); }
  if (action === "deverrouiller") { const avant = etat.machine; etat.machine = nom; await toutDeverrouiller(); etat.machine = avant; return; }
  if (action === "copier") { await navigator.clipboard.writeText(m.hote); return toast("Adresse SSH copiée"); }
  // le lien de la version web de l'app sur cette ferme, jeton compris (à garder pour soi)
  if (action === "lien_web") {
    try { await navigator.clipboard.writeText(await invoke("lien_web", { machine: nom })); toast("Lien web copié (il contient le jeton de la ferme : ne le partage pas)"); }
    catch (e) { toast(String(e)); }
    return;
  }
  // Supprimer : seulement de la liste de l'app ; rien n'est arrêté ni effacé sur le serveur
  if (action === "supprimer") {
    if (!(await confirmer({ titre: `Supprimer ${nom} de l'app ?`, texte: "Il disparaît de la liste des machines. Rien n'est arrêté ni effacé sur le serveur : sa ferme et ses iPhones continuent de tourner, et « Ajouter un serveur » le remet.", bouton: "Supprimer", danger: true }))) return;
    try { await invoke("retirer_serveur", { nom }); } catch (err) { return toast(String(err), 7000); }
    if (etat.machine === nom) etat.machine = null;
    toast(`${nom} supprimé de l'app`);
    await lireFlotte(); return rendre();
  }
  let [titre, texte, bouton] = ACTIONS_SERVEUR[action] || [];
  if (action === "eteindre") texte += m?.reveil ? " Tu pourras la rallumer d'ici (bouton « Allumer »)." : " L'allumage à distance n'est pas activé : il faudra appuyer sur son bouton pour la rallumer.";
  if (titre && !(await confirmer({ titre, texte, bouton, danger: action === "eteindre" || action === "redemarrer" }))) return;
  etat.occupe["serveur:" + nom] = true; rendre();
  const suivi = ["ferme_relancer", "ferme_demarrer", "usb_relancer", "tunnel_relancer"].includes(action) ? suivreFerme(nom, action) : null;
  try { const texte = await invoke("serveur_action", { machine: nom, action }); suivi ? suivi.repondu(texte) : toast(texte, 6000); if (action === "redemarrer") etat.redemarrages[nom] = Date.now(); if (action === "eteindre") etat.extinctions[nom] = Date.now(); }
  catch (err) { suivi ? suivi.echec(String(err)) : toast(String(err), 7000); }
  delete etat.occupe["serveur:" + nom];
  await lireFlotte(); rendre();
}
// Tout déverrouiller : chaque iPhone prêt de la vue, à 250 ms d'écart (jamais tous au même instant)
async function toutDeverrouiller(action = "deverrouiller") {
  const prets = telephones(etat.machine).filter((t) => t.etat === "prêt");
  const cle = action === "verrouiller" ? "tousV" : "tous";
  etat.occupe[cle] = true; rendre();
  await Promise.all(prets.map((t, i) => new Promise((ok) => setTimeout(async () => {
    try {
      await invoke("geste", { machine: t.machine, action, tel: t.nom, nom: null });
      poserEcran(t.machine, t.nom, action === "verrouiller");
      if (action === "deverrouiller") etat.allumeA[t.machine + "/" + t.nom] = Date.now();
    } catch (e) { toast(`${t.nom} : ${e}`, 6000); }
    relireApres(t.machine, t.nom); ok();
  }, i * 250))));
  etat.occupe[cle] = false; rendre();
  if (action === "deverrouiller") new Set(prets.map((t) => t.machine)).forEach(codeManquant);
}
// iPhone pas signé (WDA impossible) : « Signer » à côté du choix de l'image. Pendant la signature : où elle en est,
// en direct (étape et durée), et le détail au survol (état chez Apple, début, vérifications).
function boutonSigner(t) {
  if (t.signe !== false) return "";
  const s = t.signature, envoi = etat.occupe[t.machine + "/" + t.nom + "signer"];
  if (!t.signature_en_cours && !envoi) return `<button class="btn" data-signer-tel title="Inscrire l'iPhone au compte Apple et signer WDA pour lui">Signer</button>`;
  const maintenant = Date.now() / 1000;
  const etapes = [["inscription", "Inscription au compte Apple"], ["traitement", "Apple traite l'iPhone"], ["signature", "Re-signature de WDA"]];
  const n = Math.max(0, etapes.findIndex(([e]) => e === s?.etape));
  const ecoule = s?.depuis ? duree(maintenant - s.depuis) : "";
  const court = !s ? "Envoi…" : s.erreur ? "Signature en échec" : n === 2 ? "Signature de WDA…" : `Signature · ${ecoule || "en cours"}`;
  const ligne = (k, v) => (v ? `<div><span>${esc(k)}</span><b>${esc(v)}</b></div>` : "");
  const date = (x) => new Date(x * 1000).toLocaleString("fr-FR", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
  const bulle = !s ? `<div class="sig-bulle"><b class="sig-titre">Signature demandée</b><p>Envoi à la ferme…</p></div>`
    : `<div class="sig-bulle"><b class="sig-titre">${s.erreur ? "Signature en échec" : "Signature en cours"}</b>
      <ol class="sig-etapes">${etapes.map(([, l], k) => `<li class="${k < n ? "fait" : k === n ? "ici" : ""}">${esc(l)}</li>`).join("")}</ol>
      <p class="${s.erreur ? "sig-err" : ""}">${esc(s.texte || "")}</p>
      <div class="sig-lignes">${ligne("Commencée", s.depuis ? date(s.depuis) : "")}${ligne("Durée", ecoule)}${ligne("État chez Apple", s.etat_apple || "")}${ligne("Dernière vérification", s.verifie ? `il y a ${duree(maintenant - s.verifie)}` : "")}${ligne("Prochaine", s.prochain ? (s.prochain > maintenant ? `dans ${duree(s.prochain - maintenant)}` : "imminente") : "")}</div></div>`;
  return `<span class="sig-direct ${s?.erreur ? "err" : ""}"><button class="btn" disabled><i class="sig-point"></i>${esc(court)}</button>${bulle}</span>`;
}
// Image de l'écran d'un iPhone : la même liste déroulante que celle de la flotte, en haut de la fiche
function selecteurTel(t) {
  const occupe = etat.occupe[t.machine + "/" + t.nom + "video"];
  const mode = occupe || t.video || "wda";
  return `<button class="liste" data-deroulant="tel" title="Image de l'écran de cet iPhone" ${occupe ? "disabled" : ""}>${occupe ? ic("relance", "tourne") : ic("m_" + mode)}<span>${MODES_VIDEO.find((m) => m[0] === mode)?.[1] || mode}</span>${ic("chevron")}</button>`;
}
// Image de toute la flotte (ou de la machine affichée) : un mode pour tous
function segmentsFlotte(tels) {
  const commun = tels.length && tels.every((t) => t.video === tels[0].video) ? tels[0].video : "";
  const occupe = etat.occupe.videoFlotte;
  const libelle = occupe || commun ? MODES_VIDEO.find((m) => m[0] === (occupe || commun))[1] : "Mixte";
  return `<button class="liste" data-deroulant="flotte" title="Image de l'écran pour toute la ${etat.machine ? "machine" : "flotte"}" ${occupe ? "disabled" : ""}>${occupe ? ic("relance", "tourne") : ic(occupe || commun ? "m_" + (occupe || commun) : "tel")}<span>${libelle}</span>${ic("chevron")}</button>`;
}
// Menu d'une liste déroulante : choix = [[valeur, libellé, aide, désactivé, à droite]] ; « à droite » (HTML) :
// une pastille d'action (Signer…) sur une ligne désactivée, qui n'est alors plus un bouton
function ouvrirDeroulant(bouton, choix, actuel, quand, logo = null) {
  fermerMenu();
  const r = bouton.getBoundingClientRect();
  let h = `<div class="menu-ctx deroulant" role="listbox">`;
  for (const [v, l, aide, off, droite] of choix) {
    const corps = `<span class="logo-choix">${ic(logo || "m_" + v)}</span><span class="txt-choix"><b>${esc(l)}</b>${aide ? `<small>${esc(aide)}</small>` : ""}</span>`;
    h += droite
      ? `<div class="ligne-choix ${off ? "off" : ""}">${corps}${droite}</div>`
      : `<button data-choix="${esc(v)}" class="${v === actuel ? "coche" : ""}" ${off ? "disabled" : ""}>${corps}<span class="marque-choix">${v === actuel ? ic("coche") : ""}</span></button>`;
  }
  document.body.insertAdjacentHTML("beforeend", h + `</div>`);
  const menu = document.querySelector(".menu-ctx:not(.sortie)");
  menu.style.minWidth = Math.max(r.width, 240) + "px";
  menu.style.left = Math.min(r.left, innerWidth - menu.offsetWidth - 8) + "px";
  menu.style.top = r.bottom + 6 + "px";
  menu.quand = quand;
}
function choixVideo(machines) {
  const qt = machines.every((m) => m.ferme.quicktime === false || m.ferme.systeme === "linux");
  const aides = { wda: "H.264 par WDA", quicktime: qt ? (machines.every((m) => m.ferme.systeme === "linux") ? "Indisponible depuis Linux avec iOS 27" : "Demande la session Python (V1), pas installée ici") : "Recopie USB, nette et fluide", coredevice: "Service d'affichage d'iOS 27+", captures: "Environ 1 image par seconde" };
  return MODES_VIDEO.map(([v, l]) => [v, l, aides[v], v === "quicktime" && qt]);
}
function menuImageFlotte(x, y) {
  fermerMenu();
  const machines = machinesOk().filter((m) => !etat.machine || m.machine === etat.machine);
  const tels = telephones(etat.machine);
  let h = `<div class="menu-ctx" role="menu"><div class="tete">Image de la flotte<small>${tels.length} iPhone${tels.length > 1 ? "s" : ""} · ${machines.map((m) => esc(m.machine)).join(", ")}</small></div>`;
  for (const [mode, l, aide] of MODES_VIDEO) {
    const tous = tels.length && tels.every((t) => t.video === mode);
    const impossible = mode === "quicktime" && machines.every((m) => m.ferme.quicktime === false || m.ferme.systeme === "linux");
    h += `<button data-flotte-video="${mode}" ${impossible ? "disabled" : ""}>${tous ? ic("coche") : `<i></i>`}<span>Tout en ${l}</span></button>`;
  }
  document.body.insertAdjacentHTML("beforeend", h + `</div>`);
  const menu = document.querySelector(".menu-ctx:not(.sortie)");
  menu.style.left = Math.min(x, innerWidth - menu.offsetWidth - 8) + "px";
  menu.style.top = Math.min(y, innerHeight - menu.offsetHeight - 8) + "px";
}
async function videoFlotte(mode) {
  const machines = machinesOk().filter((m) => !etat.machine || m.machine === etat.machine);
  const l = MODES_VIDEO.find((m) => m[0] === mode)[1];
  if (!(await confirmer({ titre: `Tout passer en ${l} ?`, bouton: `Tout en ${l}`, texte: mode === "quicktime" ? `Les sessions des iPhones qui changent de mode redémarrent, une à la fois (quelques secondes chacune).` : `Seul le flux vidéo change : les sessions restent ouvertes, sans couper ni verrouiller les iPhones.` }))) return;
  etat.occupe.videoFlotte = mode; rendre();
  for (const m of machines) {
    try { const r = await invoke("video_tous", { machine: m.machine, mode }); toast(`Changement de flux → ${l} : ${r.relances} iPhone${r.relances > 1 ? "s" : ""} (${m.machine})`, 4000); }
    catch (e) { toast(`${m.machine} : ${e}`, 7000); }
  }
  etat.occupe.videoFlotte = null;
  // QuickTime passe par une autre session (Python) : là seulement, les flux directs sont refaits
  if (mode === "quicktime") { etat.directs = {}; etat.sourcesDirect = {}; document.getElementById("page").innerHTML = ""; }
  await lireFlotte(); rendre();
}
// Place un menu près du clic : dans la fenêtre, au-dessus du clic s'il n'y a pas la place en dessous
function placerMenu(menu, x, y) {
  if (mobile()) {
    // feuille posée en bas, sur toute la largeur : facile à atteindre au pouce, jamais coupée par l'écran
    menu.classList.add("feuille");
    Object.assign(menu.style, { left: "", top: "", maxHeight: "", transformOrigin: "bottom" });
    if (!document.querySelector(".fond-feuille")) {
      const f = document.createElement("div"); f.className = "fond-feuille";
      f.addEventListener("click", () => fermerMenu());
      document.body.appendChild(f);
    }
    return;
  }
  const marge = 10;
  menu.style.maxHeight = innerHeight - 2 * marge + "px";
  const r = menu.getBoundingClientRect();
  menu.style.left = Math.max(marge, Math.min(x, innerWidth - r.width - marge)) + "px";
  let haut = y;
  if (y + r.height > innerHeight - marge) haut = y - r.height >= marge ? y - r.height : innerHeight - r.height - marge;
  menu.style.top = Math.max(marge, haut) + "px";
  menu.style.transformOrigin = haut < y ? "bottom" : "top";
}
function fermerMenu() {
  const m = document.querySelector(".menu-ctx:not(.sortie)");
  document.querySelector(".fond-feuille")?.remove();
  if (!m) return;
  m.classList.add("sortie");
  if (!pref("animations")) return m.remove();
  m.animate([{ opacity: 1, transform: "none" }, { opacity: 0, transform: "scale(.97) translateY(-4px)" }], { duration: 120, easing: "ease-in" }).onfinish = () => m.remove();
}
// Organisation de l'écran d'accueil copiée (pages, dossiers, Dock) : gardée jusqu'à la prochaine copie
function iconesCopiees() {
  try { return JSON.parse(localStorage.getItem("iconesCopiees") || "null"); } catch { return null; }
}
async function copierIcones(t) {
  try {
    const r = await invoke("icones_lire", { machine: t.machine, tel: t.nom });
    if (!r?.plist) throw new Error("rien reçu de l'iPhone");
    localStorage.setItem("iconesCopiees", JSON.stringify({ plist: r.plist, de: t.nom, cle: t.machine + "/" + t.nom, quand: Date.now() }));
    toast(tactile ? `Écran d'accueil de ${t.nom} copié : appui long sur un autre iPhone › Coller` : `Écran d'accueil de ${t.nom} copié : clic droit sur un autre iPhone › Coller`);
  } catch (err) { toast(String(err), 6000); }
}
async function collerIcones(t) {
  const c = iconesCopiees();
  if (!c) return;
  toast(`${t.nom} : rangement comme ${c.de}…`);
  try {
    await invoke("icones_ecrire", { machine: t.machine, tel: t.nom, plist: c.plist });
    toast(`${t.nom} rangé comme ${c.de}. Les apps qu'il n'a pas sont ignorées.`);
  } catch (err) { toast(String(err), 6000); }
}
function ouvrirMenu(x, y, t) {
  fermerMenu();
  if (!t) return;
  const cle = t.machine + "/" + t.nom, pret = t.etat === "prêt", v = etat.vignettes[cle];
  const allume = v ? !v.sombre : etat.sombre[cle] === false;
  const f = machineDe(t)?.ferme || {}, ios = parseInt((t.mesures || {}).ios || "0", 10);
  const qtImpossible = f.quicktime === false || (f.systeme === "linux" && ios >= 27);
  const item = (action, icone, texte, extra = "", actif = true) =>
    `<button data-menu="${action}" ${extra} ${actif ? "" : "disabled"}>${icone ? ic(icone) : `<i></i>`}<span>${texte}</span></button>`;
  const sep = `<hr>`;
  // Compact : actions rapides et modes d'image en rangées d'icônes, le reste en lignes basses
  const rapide = (action, icone, texte, extra = "", actif = true, cls = "") =>
    `<button data-menu="${action}" ${extra} class="rapide ${cls}" title="${texte}" aria-label="${texte}" ${actif ? "" : "disabled"}>${ic(icone)}</button>`;
  let h = `<div class="menu-ctx menu-tel" role="menu"><div class="tete">${esc(t.nom)}<small>${esc(t.machine)} · ${esc(libelle(t))}</small></div>`;
  h += `<div class="rangee-rapide">${rapide("fiche", "tel", "Ouvrir la fiche")}${allume ? rapide("verrouiller", "cadenas", "Verrouiller", "", pret) : rapide("deverrouiller", "ouvert", "Déverrouiller", "", pret)}${rapide("bouton", "maison", "Accueil", `data-nom="accueil"`, pret)}${rapide("bouton", "apps", "Apps ouvertes", `data-nom="apps"`, pret)}</div>`;
  h += `<div class="titre-sec">Image</div><div class="rangee-rapide">`;
  for (const [mode, l] of MODES_VIDEO) {
    const impossible = (mode === "quicktime" && qtImpossible) || (mode === "coredevice" && cdImpossible(ios));
    h += rapide("video", "m_" + mode, l + (t.video === mode ? " (actuel)" : ""), `data-mode="${mode}"`, !impossible, t.video === mode ? "coche" : "");
  }
  h += `</div>` + sep + item("tester", "test", "Tout tester", "", pret) + item("renommer", "crayon", "Renommer…");
  // Écran d'accueil : copié sur un iPhone, collé sur un autre (même d'une autre machine) ; la copie reste en mémoire
  const copie = iconesCopiees();
  h += sep + `<div class="titre-sec">Écran d'accueil</div>` + item("copier_icones", "copier", "Copier l'organisation", "", t.voulu);
  if (copie) h += item("coller_icones", "coller", copie.cle === cle ? "Coller (copiée ici)" : `Coller celle de ${esc(copie.de)}`, "", t.voulu && copie.cle !== cle);
  // Relancer : trois petits boutons sur une ligne
  const puce = (action, texte, titre, actif) => `<button data-menu="${action}" class="puce-menu" title="${titre}" ${actif ? "" : "disabled"}>${texte}</button>`;
  h += sep + `<div class="titre-sec">Relancer</div><div class="rangee-puces">${puce("relancer", "WDA", "Relancer WDA", pret)}${puce("relancer_session", "Session", "Relancer la session", t.voulu)}${puce("relancer_usb", "USB", "Relancer la prise USB", t.voulu)}</div>`;
  // WDA du serveur installé sur l'iPhone maintenant (même si la mise à jour automatique est coupée)
  h += item("maj_wda", "fleche-bas", "Mettre à jour WDA", "", t.voulu && t.signe !== false);
  h += t.voulu ? item("fermer", "marche", "Débrancher proprement") : item("ouvrir", "marche", "Démarrer la session");
  // pas encore signé (WDA) : tourne en CoreDevice ou en captures ; signer l'inscrit chez Apple puis re-signe WDA
  if (t.signe === false) h += sep + item("signer", "cle", t.signature_en_cours ? "Signature en cours chez Apple" : "Signer cet iPhone (WDA)…", "", !t.signature_en_cours);
  h += sep + item("retirer_tel", "corbeille", "Retirer de la ferme…", `class="danger"`);
  const ouvert = localStorage.getItem("detailsTel") === "oui";
  h += sep + `<button data-details-tel class="details-tel ${ouvert ? "ouvert" : ""}">${ic("info")}<span>Détails</span>${ic("chevron")}</button>`;
  h += `<div class="details-corps" ${ouvert ? "" : "hidden"}>${infosTel(t)}</div></div>`;
  document.body.insertAdjacentHTML("beforeend", h);
  const menu = document.querySelector(".menu-ctx:not(.sortie)");
  menu.dataset.m = t.machine; menu.dataset.t = t.nom;
  placerMenu(menu, x, y);
}
document.addEventListener("click", async (e) => {
  const der = e.target.closest("[data-deroulant]");
  if (der && !der.disabled) {
    e.stopPropagation();
    if (document.querySelector(".deroulant:not(.sortie)")) return fermerMenu();
    if (der.dataset.deroulant === "tel") {
      const t = trouverTel(etat.machine, etat.tel);
      if (!t) return;
      const ios = parseInt((t.mesures || {}).ios || "0", 10), f = machineDe(t)?.ferme || {};
      const choix = choixVideo([machineDe(t)].filter(Boolean)).map(([v, l, a, off]) => {
        if (v === "quicktime") return [v, l, f.quicktime === false ? (f.systeme === "linux" ? "qvh ou la session Python (V1) manquent sur " : "Demande la session Python (V1), pas installée sur ") + t.machine : f.systeme === "linux" && ios >= 27 ? "Indisponible depuis Linux avec iOS 27" : "Recopie USB, nette et fluide", f.quicktime === false || (f.systeme === "linux" && ios >= 27)];
        if (v === "coredevice" && cdImpossible(ios)) return [v, l, CD_IOS, true];
        if (v === "coredevice" && t.sans_flux_coredevice) return [v, l, "Pas de vidéo CoreDevice sur cet iPhone", true];
        // WDA demande un iPhone signé : sinon une pastille « Signer », ou l'attente d'Apple
        if (v === "wda" && t.signe === false) return [v, l, t.signature_en_cours ? "Indisponible : signature en cours chez Apple" : "Indisponible : iPhone pas signé", true];
        return [v, l, a, off];
      });
      return ouvrirDeroulant(der, choix, t.video, (v) => choisirVideo(v, t));
    }
    if (der.dataset.deroulant === "flotte") {
      const machines = machinesOk().filter((m) => !etat.machine || m.machine === etat.machine), tels = telephones(etat.machine);
      const commun = tels.length && tels.every((t) => t.video === tels[0].video) ? tels[0].video : "";
      return ouvrirDeroulant(der, choixVideo(machines), commun, (v) => videoFlotte(v));
    }
    if (der.dataset.deroulant === "forfait") return choisirIphoneForfait(der);
    const m = machinesOk().find((x) => x.machine === der.dataset.m);
    if (der.dataset.deroulant === "decharge") {
      const r = m.ferme.relance_decharge || {};
      return ouvrirDeroulant(der, SEUILS_DECHARGE.map((v) => [String(v), v ? `Sous ${v} %` : "Coupée", v ? "" : "Une notification seulement", false]), String(r.active ? r.seuil : 0), async (v) => {
        try { await invoke("relance_decharge", { machine: m.machine, active: +v > 0, seuil: +v || r.seuil || 30 }); toast(+v ? `Relance USB sous ${v} %` : "Relance USB coupée"); }
        catch (err) { toast(String(err), 6000); }
        await lireFlotte(); rendre();
      }, "relance");
    }
    if (der.dataset.deroulant === "repos")
      return ouvrirDeroulant(der, DELAIS_REPOS.map(([s]) => [String(s), dureeRepos(s), s === 0 ? "L'iPhone reste déverrouillé" : "", false]), String(m.ferme.repos_s ?? 60), async (v) => {
        try { await invoke("repos", { machine: m.machine, secondes: +v }); toast(`Verrouillage : ${dureeRepos(+v)}`); } catch (err) { toast(String(err), 6000); }
        await lireFlotte(); rendre();
      }, "horloge");
    return ouvrirDeroulant(der, choixVideo([m]), m.ferme.video_defaut || "wda", async (v) => {
      try { await invoke("video_defaut", { machine: m.machine, mode: v }); toast(`Image par défaut : ${MODES_VIDEO.find((x) => x[0] === v)[1]}`); }
      catch (err) { toast(String(err), 6000); }
      await lireFlotte(); rendre();
    });
  }
  const signer = e.target.closest("[data-signer-tel]");
  if (signer && !signer.disabled) { e.stopPropagation(); const t = trouverTel(etat.machine, etat.tel); return t && signerTel(t); }
  const choix = e.target.closest(".deroulant [data-choix]");
  if (choix) { e.stopPropagation(); const menu = choix.closest(".deroulant"), v = choix.dataset.choix; fermerMenu(); return menu.quand?.(v); }
  const cloche = e.target.closest("[data-cloche]");
  if (cloche) { e.stopPropagation(); return document.querySelector(".notifs:not(.sortie)") ? fermerMenu() : ouvrirCloche(cloche); }
  const segment = e.target.closest(".segments.petit [data-flotte-video]");
  if (segment && !segment.disabled) { e.stopPropagation(); return videoFlotte(segment.dataset.flotteVideo); }
  const menu = document.querySelector(".menu-ctx:not(.sortie)");
  if (!menu) return;
  const ef = e.target.closest("[data-notif-effacer]"), tout = e.target.closest("[data-notif-tout]");
  if (ef || tout) {
    e.stopPropagation();
    effacerNotifs(tout ? notifications(etat.machine).map((n) => n.id) : [ef.dataset.notifEffacer]);

    rendre();
    const neuf = document.querySelector("[data-cloche]");
    document.querySelector(".notifs")?.remove();
    return neuf ? ouvrirCloche(neuf, false) : undefined;
  }
  const na = e.target.closest("[data-notif-arrivee]"), nt = e.target.closest("[data-notif-tel]");
  if (na || nt) {
    e.stopPropagation(); fermerMenu();
    if (na) { const a = arrivees().find((x) => x.cle === na.dataset.notifArrivee); return aller("arrivee", { arrivee: na.dataset.notifArrivee }); }
    return aller("tel", { machine: nt.dataset.m, tel: nt.dataset.notifTel });
  }
  const fv = e.target.closest("[data-flotte-video]");
  if (fv) { e.stopPropagation(); fermerMenu(); return videoFlotte(fv.dataset.flotteVideo); }
  const det = e.target.closest(".menu-ctx [data-details-tel]");
  if (det) {
    e.stopPropagation();
    const corps = det.nextElementSibling, ouvert = corps.hidden;
    corps.hidden = !ouvert; det.classList.toggle("ouvert", ouvert);
    localStorage.setItem("detailsTel", ouvert ? "oui" : "non");
    const menu = det.closest(".menu-ctx"), r = menu.getBoundingClientRect();
    if (r.bottom > innerHeight - 10) menu.style.top = Math.max(10, innerHeight - r.height - 10) + "px";
    return;
  }
  const bs = e.target.closest(".menu-ctx [data-serveur]");
  if (bs) { e.stopPropagation(); const nom = bs.closest(".menu-ctx").dataset.serveur; fermerMenu(); return actionServeur(nom, bs.dataset.serveur); }
  const b = e.target.closest(".menu-ctx [data-menu]");
  if (!b) { if (!e.target.closest(".menu-ctx")) fermerMenu(); return; }
  e.stopPropagation();
  const t = trouverTel(menu.dataset.m, menu.dataset.t), action = b.dataset.menu;
  fermerMenu();
  if (!t) return;
  if (action === "fiche") return ouvrirTel(t.machine, t.nom);
  if (action === "renommer") { aller("tel", { machine: t.machine, tel: t.nom }); return requestAnimationFrame(editerNom); }
  if (action === "video") return choisirVideo(b.dataset.mode, t);
  if (action === "retirer_tel") return retirerTel(t);
  if (action === "signer") return signerTel(t);
  if (action === "maj_wda") return majWda(t);
  if (action === "copier_icones") return copierIcones(t);
  if (action === "coller_icones") return collerIcones(t);
  await faireGeste(t.machine, t.nom, action, b.dataset.nom ? { nom: b.dataset.nom } : {});
  relireApres(t.machine, t.nom);
}, true);
addEventListener("keydown", (e) => { if (e.key === "Escape") fermerMenu(); });
document.addEventListener("change", async (e) => {
  const def = e.target.closest("select[data-video-defaut]");
  if (def) {
    def.blur();
    try { await invoke("video_defaut", { machine: def.dataset.videoDefaut, mode: def.value }); toast(`Image par défaut : ${MODES_VIDEO.find((m) => m[0] === def.value)[1]}`); }
    catch (err) { toast(String(err), 6000); }
    await lireFlotte(); return rendre();
  }
  const sel = e.target.closest("select[data-image-flotte]");
  if (!sel || !sel.value) return;
  const mode = sel.value;
  sel.blur();
  videoFlotte(mode);
});
addEventListener("blur", fermerMenu);
document.getElementById("page")?.addEventListener("scroll", fermerMenu);
async function ouvrirDirect(t = trouverTel(etat.machine, etat.tel)) {
  if (!t || t.etat !== "prêt" || !t.url) return;
  const cle = t.machine + "/" + t.nom;
  const source = t.url + "#" + (t.pid || "");
  if (etat.directs[cle] && etat.sourcesDirect[cle] === source) return;
  if (etat.directEnCours[cle]) return;
  etat.directEnCours[cle] = true; trace("direct demandé " + cle);
  // une session relancée (autre pid) refait l'écran : l'ancien restait sur une liaison morte
  try { etat.directs[cle] = (await invoke("direct", { machine: t.machine, url: t.url, port: t.port || null })) + "&s=" + (t.pid || ""); etat.sourcesDirect[cle] = source; }
  catch (e) { toast(String(e), 6000); }
  etat.directEnCours[cle] = false; trace("direct reçu " + cle);
  rendre();
  if (etat.directs[cle] && etat.vue === "tel") etatEcran("Connexion à l'écran…", null);
}
// Mac passé d'un réseau à l'autre (partage 4G) : les tunnels SSH des écrans meurent, et l'écran restait sur « Connexion
// à l'écran… » sur l'ancienne adresse (2026-12-17). Redemandé toutes les 3 s : même adresse si le tunnel vit encore.
let directsVerifies = false;
if (!WEB) setInterval(async () => {
  if (document.hidden || directsVerifies) return;
  directsVerifies = true;
  let change = false;
  try {
    await Promise.all(Object.keys(etat.directs).map(async (cle) => {
      const i = cle.indexOf("/"), t = trouverTel(cle.slice(0, i), cle.slice(i + 1));
      if (!t || t.etat !== "prêt" || !t.url || etat.directEnCours[cle] || !etat.directs[cle]) return;
      etat.directEnCours[cle] = true;
      try {
        const url = (await invoke("direct", { machine: t.machine, url: t.url, port: t.port || null })) + "&s=" + (t.pid || "");
        if (url !== etat.directs[cle]) { etat.directs[cle] = url; etat.sourcesDirect[cle] = t.url + "#" + (t.pid || ""); change = true; trace("direct rouvert " + cle); }
      } catch (_) {} // réseau coupé : nouvel essai au prochain passage
      etat.directEnCours[cle] = false;
    }));
  } finally { directsVerifies = false; }
  if (change) rendre();
}, 3000);
const vignettesEnCours = {};
function relireApres(machine, nom) {
  for (const ms of [700, 1800, 3500]) setTimeout(() => lireVignette(machine, nom), ms);
}
async function lireVignette(machine, nom) {
  const cle = machine + "/" + nom;
  if (!machine || !nom || vignettesEnCours[cle]) return;
  vignettesEnCours[cle] = true;
  try {
    const src = await invoke("vignette", { machine, tel: nom });
    const sombre = sombreDuDirect(cle) ?? (await estSombre(src));
    etat.sombre[cle] = sombre && Date.now() - (etat.allumeA[cle] || 0) < 8000 ? false : sombre;
    const avant = etat.vignettes[cle];
    etat.vignettes[cle] = { src, t: Date.now(), sombre };
    const img = document.querySelector(`.tel[data-tel="${CSS.escape(nom)}"][data-m="${CSS.escape(machine)}"] .ecran img`);
    if (img && avant && avant.sombre === sombre) img.src = src; else rendre();
  } catch (e) { /* pas prêt */ }
  vignettesEnCours[cle] = false;
}
// Hors WDA, la capture vient de CoreDevice, qui rend l'écran d'accueil même écran éteint : seul le direct
// (noir quand l'écran dort) dit vrai. null : pas de direct, on juge la capture.
function sombreDuDirect(cle) {
  const t = trouverTel(...cle.split(/\/(.*)/s).slice(0, 2));
  if (!t) return null;
  // WDA : sa capture peut garder l'ancienne image écran éteint ; un direct noir l'emporte, sinon on juge la capture
  if (!["coredevice", "quicktime", "captures"].includes(t.video)) return etat.sombreDirect[cle] === true ? true : null;
  return typeof etat.sombreDirect[cle] === "boolean" ? etat.sombreDirect[cle] : null;
}
// Écran éteint : la capture est presque noire (iOS 27 ne dit pas à WDA s'il est verrouillé).
function estSombre(src) {
  return new Promise((ok) => {
    const i = new Image();
    i.onload = () => {
      const c = document.createElement("canvas"); c.width = 24; c.height = 52;
      const x = c.getContext("2d"); x.drawImage(i, 0, 0, 24, 52);
      const d = x.getImageData(0, 0, 24, 52).data; let max = 0;
      for (let k = 0; k < d.length; k += 4) max = Math.max(max, d[k], d[k + 1], d[k + 2]);
      ok(max < 14);
    };
    i.onerror = () => ok(false);
    i.src = src;
  });
}
// Fiche : l'écran toutes les 1,5 s. Flotte : chaque iPhone prêt toutes les 20 s, deux à la fois au plus.
// Flotte : l'écran de chaque iPhone prêt toutes les 8 s, deux à la fois au plus. La fiche, elle, a le direct.
function rafraichirVignettes() {
  if (!["flotte", "traiter"].includes(etat.vue)) return;
  // en direct aussi (toutes les 10 s) : la capture dit si l'écran est éteint et sert de fond en attendant le direct
  const prets = telephones(etat.machine).filter((t) => t.etat === "prêt");
  // jamais vues (ouverture de l'app, serveur ajouté) : six à la fois, pour que la flotte se remplisse vite
  const jamais = prets.filter((t) => !etat.vignettes[t.machine + "/" + t.nom]);
  (jamais.length ? jamais.slice(0, 6) : prets.filter((t) => Date.now() - (etat.vignettes[t.machine + "/" + t.nom]?.t || 0) > (etat.directCartes && etat.directs[t.machine + "/" + t.nom] ? 10000 : 4000)).slice(0, 2))
    .forEach((t) => lireVignette(t.machine, t.nom));
}

// ---------------------------------------------------------------- notifications
// « Notifier quand prêt » : l'app prévient quand l'iPhone passe « prêt » (gardé si l'app est relancée ;
// app fermée, rien ne part : la ferme n'envoie pas de notification elle-même).
async function basculerNotification(cle) {
  if (etat.notifier.includes(cle)) etat.notifier = etat.notifier.filter((x) => x !== cle);
  else {
    const n = tauri && tauri.notification;
    if (n && !(await n.isPermissionGranted()) && (await n.requestPermission()) !== "granted") {
      toast(WINDOWS ? "Windows refuse les notifications de l'app : Paramètres › Système › Notifications" : "macOS refuse les notifications de l'app : Réglages Système › Notifications", 7000);
    }
    etat.notifier.push(cle);
  }
  localStorage.setItem("notifier", JSON.stringify(etat.notifier));
  rendre();
}
function verifierNotifications() {
  for (const cle of [...etat.notifier]) {
    const [machine, udid] = cle.split("/");
    const t = telephones(machine).find((x) => cleDe(x.udid) === udid);
    if (!t || t.etat !== "prêt") continue;
    try { tauri.notification.sendNotification({ title: `${t.nom} est prêt`, body: `Sur ${machine} : verrouillé, WDA en veille.` }); } catch (e) { /* hors de l'app */ }
    toast(`${t.nom} est prêt`, 8000);
    etat.notifier = etat.notifier.filter((x) => x !== cle);
    localStorage.setItem("notifier", JSON.stringify(etat.notifier));
  }
}

// ---------------------------------------------------------------- confirmation
async function retirerTel(t) {
  const ok = await confirmer({ titre: `Retirer ${t.nom} de ${t.machine} ?`, texte: "Sa session s'arrête et la ferme l'oublie. Rien n'est effacé sur l'iPhone. S'il reste branché, il reviendra comme un nouvel iPhone.", bouton: "Retirer", danger: true });
  if (!ok) return;
  try {
    await invoke("retirer_tel", { machine: t.machine, tel: t.nom });
    toast(`${t.nom} retiré de ${t.machine}`);
    if (etat.vue === "tel" && etat.machine === t.machine && etat.tel === t.nom) aller("flotte", { machine: t.machine });
  } catch (e) { toast(`${t.nom} : ${e}`, 6000); }
  await lireFlotte(); rendre();
}
// Clic droit sur une machine › « Réglages de la machine… » : ses réglages dans une petite fenêtre, par-dessus la page.
// Redessinée à chaque rendre() (les interrupteurs passent par les mêmes gestionnaires que dans Paramètres).
function contenuReglagesMachine(nom) {
  const m = machinesOk().find((x) => x.machine === nom);
  if (!m) return `<div class="tete-modale"><h3>${esc(nom)}</h3><button class="btn petit" data-fermer-machine>Fermer</button></div><p class="sous">Machine injoignable pour l'instant.</p>`;
  const s = m.ferme.repos_s ?? 60;
  return `<div class="tete-modale"><h3>${ic("reglages")}Réglages · ${esc(nom)}</h3><button class="fermer-modale" data-fermer-machine title="Fermer">✕</button></div>
    ${panneauNouveaux(nom)}
    <div class="titre-section">Écran</div><div class="panneau prefs"><div class="pref"><div><b>Verrouillage sans activité</b><p>Un iPhone que personne ne regarde ni ne touche se reverrouille après ce délai.</p></div>
      <button class="liste" data-deroulant="repos" data-m="${esc(nom)}">${ic("horloge")}<span>${dureeRepos(s)}</span>${ic("chevron")}</button></div></div>
    ${m.ferme.relance_decharge ? `<div class="titre-section">Batterie</div><div class="panneau prefs">${prefDecharge(m)}</div>` : ""}`;
}
function ouvrirReglagesMachine(nom) {
  fermerMenu();
  document.getElementById("modale-machine")?.remove();
  etat.modaleMachine = nom;
  const fond = document.createElement("div");
  fond.className = "modale-fond"; fond.id = "modale-machine";
  fond.innerHTML = `<div class="modale modale-machine">${contenuReglagesMachine(nom)}</div>`;
  const fermer = () => {
    etat.modaleMachine = null; removeEventListener("keydown", echap);
    if (!pref("animations")) return fond.remove();
    fond.classList.add("part"); setTimeout(() => fond.remove(), 160);
  };
  const echap = (e) => { if (e.key === "Escape" && !document.querySelector(".menu-ctx")) fermer(); };
  addEventListener("keydown", echap);
  fond.addEventListener("click", (e) => { if (e.target === fond || e.target.closest("[data-fermer-machine]")) fermer(); });
  document.body.appendChild(fond);
}
function majReglagesMachine() {
  const boite = document.querySelector("#modale-machine .modale");
  if (!boite || !etat.modaleMachine) return;
  const tmp = document.createElement("div"); tmp.innerHTML = contenuReglagesMachine(etat.modaleMachine);
  morph(boite, tmp);
}
function confirmer({ titre, texte, bouton, danger }) {
  return new Promise((repondre) => {
    const fond = document.createElement("div");
    fond.className = "modale-fond";
    fond.innerHTML = `<div class="modale"><h3>${esc(titre)}</h3><p>${texte}</p><div class="actions"><button class="btn" data-non>Annuler</button><button class="btn ${danger ? "danger plein" : "prim"}" data-oui>${esc(bouton)}</button></div></div>`;
    const fin = (v) => {
      repondre(v);
      if (!pref("animations")) return fond.remove();
      fond.classList.add("part");
      setTimeout(() => fond.remove(), 160);
    };
    fond.addEventListener("click", (e) => { if (e.target === fond || e.target.closest("[data-non]")) fin(false); else if (e.target.closest("[data-oui]")) fin(true); });
    document.body.appendChild(fond);
    fond.querySelector("[data-non]").focus();
  });
}
const AVERTISSEMENTS = {
  supprimer_profil: (n, wda) => ({ titre: `Supprimer le profil « ${n} » ?`, bouton: "Supprimer chez Apple", danger: true,
    texte: `Les apps signées avec ce profil ne se lanceront plus sur les iPhones.${wda ? " <b>C'est un profil de WDA :</b> les iPhones qui l'utilisent ne pourront plus être pilotés tant que WDA n'est pas re-signé." : ""} Impossible d'annuler.` }),
  revoquer_certificat: (n, local) => ({ titre: `Révoquer « ${n} » ?`, bouton: "Révoquer chez Apple", danger: true,
    texte: `Tous les profils faits avec ce certificat deviennent invalides et leurs apps ne se lancent plus.${local ? " <b>C'est le certificat d'ios-scrcpy :</b> il faudra en créer un nouveau, puis re-signer WDA." : ""} Impossible d'annuler.` }),
  desactiver: (n) => ({ titre: `Désactiver ${n} ?`, bouton: "Désactiver", danger: true,
    texte: "Il sortira des prochains profils : WDA ne pourra plus y être installé. Il compte toujours dans la limite de 100 iPhones par an. Réactivable ensuite." }),
  activer: (n) => ({ titre: `Réactiver ${n} ?`, bouton: "Réactiver", texte: "Il entrera dans le prochain profil de WDA." }),
};
async function modifierApple(action, id) {
  const a = etat.apple;
  const objet = [...a.certificats, ...a.profils, ...(a.appareils || [])].find((x) => x.id === id);
  if (!objet) return;
  const avis = AVERTISSEMENTS[action](objet.nom, action === "supprimer_profil" ? objet.nom.startsWith("scx WDA") : id === a.certificat_local);
  if (!(await confirmer(avis))) return;
  etat.occupe["apple" + id] = true; rendre();
  try { await invoke("apple_modifier", { action, id }); toast(`${objet.nom} : fait`); }
  catch (e) { toast(String(e), 7000); }
  etat.occupe["apple" + id] = false;
  await lireApple(true); lireOutils();
}

// ---------------------------------------------------------------- actions
// Verrouillé / déverrouillé par l'app : affiché tout de suite, puis confirmé par une capture 2,5 s après
function poserEcran(machine, nom, sombre) {
  const cle = machine + "/" + nom;
  etat.sombre[cle] = sombre;
  if (etat.vignettes[cle]) etat.vignettes[cle].sombre = sombre;
  if (!sombre) etat.allumeA[cle] = Date.now(); else delete etat.allumeA[cle];
  setTimeout(() => lireVignette(machine, nom), 2500);
}
// « Déverrouiller » sans code enregistré s'arrête à l'écran de saisie de l'iPhone : le dire, et y mener
function codeManquant(machine) {
  if (etat.flotte.find((m) => m.machine === machine)?.ferme?.code !== false) return;
  toast(`Pas de code enregistré sur ${machine} : l'iPhone reste sur sa saisie du code`, 9000, WEB ? null : { texte: "Enregistrer le code", faire: () => aller("codes") });
}
async function faireGeste(machine, nom, action, extra = {}) {
  const cle = machine + "/" + nom;
  etat.occupe[cle + action] = true; rendre();
  // Ni « déverrouillé » ni « verrouillé » : iOS 27 ne dit pas l'état, l'écran en direct le montre.
  const noms = { ouvrir: "démarrage demandé", fermer: "session arrêtée, tu peux le débrancher", relancer: "WDA relancé", bouton: "",
    relancer_session: "session relancée", relancer_usb: "prise USB relancée, il se reconnecte" };
  try {
    if (action === "tester") panneauTests(nom);
    const appel = invoke("geste", { machine, action, tel: nom, nom: extra.nom || null });
    if (SUIVIS[action]) suivreAction(machine, nom, action, appel);
    const r = await appel;
    if (action === "deverrouiller" || action === "verrouiller") poserEcran(machine, nom, action === "verrouiller");
    if (action === "deverrouiller") codeManquant(machine);
    if (action === "tester") {
      etat.tests[cle] = r;
      panneauTests(nom, r);
    } else if (noms[action] && !SUIVIS[action]) toast(`${nom} : ${noms[action]}`);
  } catch (e) { if (action === "tester") panneauTests(nom, null, String(e)); else toast(`${nom} : ${e}`, 6000); }
  etat.occupe[cle + action] = false;
  await lireFlotte();

}

async function choisirCle() {
  if (!tauri || !tauri.dialog) return;
  const chemin = await tauri.dialog.open({ multiple: false, filters: [{ name: "Clé App Store Connect", extensions: ["p8"] }] });
  if (chemin) deposerCle(String(chemin));
}
function deposerCle(chemin) {
  const nom = chemin.split(/[\\/]/).pop();
  const m = nom.match(/^AuthKey_([A-Z0-9]+)\.p8$/i);
  Object.assign(etat.cle, { chemin, id: m ? m[1] : etat.cle.id, resultat: null, erreur: m ? null : "Ce n'est pas un fichier AuthKey_XXXX.p8" });
  rendre();
  verifierCle();
}
async function verifierCle() {
  const c = etat.cle;
  c.id = document.getElementById("cle-id")?.value.trim() ?? c.id;
  c.emetteur = document.getElementById("cle-emetteur")?.value.trim() ?? c.emetteur;
  if (!c.chemin || !c.emetteur) { rendre(); return; }
  c.verif = true; c.erreur = null; document.activeElement?.blur(); rendre();
  try { c.resultat = await invoke("configurer_apple", { chemin: c.chemin, emetteur: c.emetteur, id: c.id || null }); lireOutils(); lireApple(true); }
  catch (e) { c.erreur = String(e); c.resultat = null; }
  c.verif = false; rendre();
}

document.addEventListener("click", async (ev) => {
  const el = ev.target.closest("[data-direct-cartes],[data-tout-deverrouiller],[data-tout-verrouiller],[data-onglet-tel],[data-pref],[data-onglet],[data-vider-cache],[data-notifs-revenir],[data-h264],[data-signer-auto],[data-wda-maj-auto],[data-raccourci-creer],[data-raccourci-enregistrer],[data-wifi-enregistrer],[data-proxy-enregistrer],[data-proxy-retirer],[data-proxy-tel-ok],[data-proxy-tel-serveur],[data-proxy-tel-aucun],[data-mode-dev-auto],[data-oublier-debranches],[data-accessoires],[data-masquer-attente],[data-grouper],[data-ferme-locale],[data-prefs-defaut],[data-video],[data-reessayer],[data-copier],[data-apple],[data-carte],[data-renommer],[data-annuler-renommage],[data-notifier],[data-vue],[data-tel],[data-arrivee],[data-g],[data-lien],[data-retirer],[data-tuto],[data-etape],[data-creer-certificat],[data-tester],#depot");
  if (!el || el.disabled) return;
  const d = el.dataset;
  if (el.id === "depot") return choisirCle();
  if (d.carte) {
    await faireGeste(d.m, d.t, d.carte, d.nom ? { nom: d.nom } : {});
    relireApres(d.m, d.t);
    return;
  }
  if (d.renommer) return editerNom();
  if (d.annulerRenommage !== undefined) { etat.renommage = null; document.activeElement.blur(); return rendre(); }
  if (d.notifier) return basculerNotification(d.notifier);
  if (d.vue && etat.vue === "tel") return fermerTel(d.vue, { machine: d.machine || null });
  if (d.vue === "parametres") etat.onglet = "general";
  if (d.vue) return aller(d.vue, { machine: d.machine || null, etape: d.etape !== undefined ? +d.etape : etat.etape });
  if (d.etape !== undefined) return d.etape === "fin" ? aller("flotte") : aller("assistant", { etape: d.etape === "bilan" ? -1 : +d.etape });
  if (d.tel) return ouvrirTel(d.m, d.tel);
  if (d.arrivee) return aller("arrivee", { arrivee: d.arrivee });
  if (d.lien) return ouvrirLien(d.lien);
  if (d.apple) return modifierApple(d.apple, d.id);
  if (d.accessoires) {
    localStorage.setItem("accessoiresOk", JSON.stringify([...new Set([...accessoiresOk(), d.accessoires])]));
    return rendre();
  }
  if (d.oublierDebranches) {
    const actif = !el.classList.contains("on");
    el.classList.toggle("on", actif); el.setAttribute("aria-checked", actif);
    try { await invoke("oublier_debranches", { machine: d.oublierDebranches, actif }); toast(actif ? "Les iPhones débranchés plus de 10 min seront retirés" : "Les iPhones débranchés restent dans la ferme"); eclat(el, 0.5); }
    catch (e) { el.classList.toggle("on", !actif); toast(String(e), 7000); }
    return lireFlotte();
  }
  if (d.modeDevAuto) {
    const actif = !el.classList.contains("on");
    el.classList.toggle("on", actif); el.setAttribute("aria-checked", actif);
    try { await invoke("mode_dev_auto", { machine: d.modeDevAuto, actif }); toast(actif ? "Mode développeur activé à distance quand iOS le permet" : "Mode développeur activé à la main"); eclat(el, 0.5); }
    catch (e) { el.classList.toggle("on", !actif); toast(String(e), 7000); }
    return lireFlotte();
  }
  if (el.hasAttribute("data-raccourci-creer")) {
    el.disabled = true;
    try { await invoke("raccourci_creer"); toast("Raccourci ouvert dans Raccourcis : ajoute-le, puis clic droit › Partager › Copier le lien iCloud, et colle le lien ici.", 12000); }
    catch (e) { toast(String(e), 10000); }
    el.disabled = false;
    return;
  }
  if (el.matches("[data-proxy-tel-ok],[data-proxy-tel-serveur],[data-proxy-tel-aucun]")) {
    const t = trouverTel(etat.machine, etat.tel);
    if (!t) return;
    const boite = el.closest(".sous-outil") || document;
    const v = (q) => boite.querySelector(q)?.value || "";
    let proxy = null;
    if (el.hasAttribute("data-proxy-tel-aucun")) proxy = { aucun: true };
    else if (el.hasAttribute("data-proxy-tel-ok")) {
      proxy = lireProxy(v("[data-proxy-tel]"), v("[data-proxy-tel-utilisateur]"), v("[data-proxy-tel-mdp]"));
      if (!proxy) return toast("Indique « hôte:port » ou une adresse .pac", 5000);
    }
    return changerProxy(t.machine, t.udid, proxy, [t]);
  }
  if (el.hasAttribute("data-proxy-enregistrer") || el.hasAttribute("data-proxy-retirer")) {
    const v = (q) => document.querySelector(q)?.value || "";
    const proxy = el.hasAttribute("data-proxy-retirer") ? null : lireProxy(v("[data-proxy-adresse]"), v("[data-proxy-utilisateur]"), v("[data-proxy-mdp]"));
    if (el.hasAttribute("data-proxy-enregistrer") && !proxy) return toast("Indique « hôte:port » ou une adresse .pac", 5000);
    return (async () => {
      for (const m of machinesOk().filter((m) => m.ferme.wifi?.nom)) {
        // les iPhones qui ont leur propre proxy ne changent pas
        await changerProxy(m.machine, null, proxy, telephones(m.machine).filter((t) => !m.ferme.wifi.proxys?.[t.udid]));
      }
    })();
  }
  if (el.hasAttribute("data-wifi-enregistrer")) {
    const nom = document.querySelector("[data-wifi-nom]")?.value || "", mdp = document.querySelector("[data-wifi-mdp]")?.value || "";
    return enregistrerWifi(nom, mdp);
  }
  if (el.hasAttribute("data-raccourci-enregistrer")) {
    const champ = document.querySelector("[data-raccourci-lien]");
    return enregistrerRaccourci(champ ? champ.value : "");
  }
  if (d.wdaMajAuto) {
    const actif = !el.classList.contains("on");
    el.classList.toggle("on", actif); el.setAttribute("aria-checked", actif);
    try { await invoke("wda_maj_auto", { machine: d.wdaMajAuto, actif }); toast(actif ? "WDA mis à jour d'office sur les iPhones" : "WDA mis à jour seulement à la demande"); eclat(el, 0.5); }
    catch (e) { el.classList.toggle("on", !actif); toast(String(e), 7000); }
    return lireFlotte();
  }
  if (d.signerAuto) {
    const actif = !el.classList.contains("on");
    el.classList.toggle("on", actif); el.setAttribute("aria-checked", actif);
    try { await invoke("signer_auto", { machine: d.signerAuto, actif }); toast(actif ? "Nouveaux iPhones signés d'office" : "Nouveaux iPhones signés à la demande"); eclat(el, 0.5); }
    catch (e) { el.classList.toggle("on", !actif); toast(String(e), 7000); }
    return lireFlotte();
  }
  if (el.hasAttribute("data-direct-cartes")) {
    // L'interrupteur glisse d'abord, puis seuls les écrans des cartes changent, en fondu (pas de page vide)
    etat.directCartes = !etat.directCartes; localStorage.setItem("directCartes", etat.directCartes ? "oui" : "non");
    el.classList.toggle("on", etat.directCartes);
    await new Promise((ok) => setTimeout(ok, 170));
    const page = document.getElementById("page");
    page.classList.add("bascule");
    if (etat.directCartes) telephones(etat.machine).filter((t) => t.etat === "prêt").slice(0, 12).forEach((t) => ouvrirDirect(t));
    else rafraichirVignettes();
    rendre();
    setTimeout(() => page.classList.remove("bascule"), 700);
    return;
  }
  if (el.hasAttribute("data-tout-deverrouiller")) return toutDeverrouiller();
  if (el.dataset.journalVue) { localStorage.setItem("journalVue", el.dataset.journalVue); return rendre(); }
  if (el.dataset.ongletTel) {
    localStorage.setItem("ongletTel", el.dataset.ongletTel); rendre();
    if (pref("animations")) document.querySelector(".corps-tel")?.animate([{ opacity: 0, transform: "translateY(4px)" }, { opacity: 1, transform: "none" }], { duration: 180, easing: "cubic-bezier(.2,.8,.2,1)" });
    return;
  }
  if (el.hasAttribute("data-tout-verrouiller")) return toutDeverrouiller("verrouiller");
  if (d.onglet) {
    etat.onglet = d.onglet;
    if (d.onglet === "apple") { lireApple(true); lireAid(); }
    rendre();
    if (pref("animations")) document.querySelector(".contenu-onglet")?.animate([{ opacity: 0, transform: "translateY(6px)" }, { opacity: 1, transform: "none" }], { duration: 200, easing: "cubic-bezier(.2,.8,.2,1)" });
    return;
  }
  if (el.hasAttribute("data-ferme-locale")) {
    const activer = !el.classList.contains("on");
    if (!activer && !(await confirmer({ titre: "Couper la ferme de ce Mac ?", texte: "Les iPhones branchés sur ce Mac ne seront plus joignables depuis l'app. Leur configuration est gardée.", bouton: "Couper" }))) return;
    el.classList.toggle("on", activer); etat.occupe.fermeLocale = true;
    try { etat.fermeLocale = await invoke("ferme_locale", { activer }); toast(activer ? "Ferme de ce Mac démarrée : les iPhones branchés vont apparaître" : "Ferme de ce Mac coupée"); }
    catch (err) { toast(String(err), 8000); etat.fermeLocale = null; }
    delete etat.occupe.fermeLocale;
    await lireFlotte(); return rendre();
  }
  if (el.hasAttribute("data-grouper")) { await garderImagesCartes(); localStorage.setItem("pref:grouperMachines", grouper() ? "non" : "oui"); return rendre(); }
  if (el.hasAttribute("data-masquer-attente")) { await garderImagesCartes(); localStorage.setItem("pref:masquerAttente", pref("masquerAttente") ? "non" : "oui"); return rendre(); }
  if (el.hasAttribute("data-h264")) { el.classList.toggle("on"); el.setAttribute("aria-checked", el.classList.contains("on")); return; }
  if (el.hasAttribute("data-vider-cache")) {
    etat.vignettes = {}; etat.cliches = {}; etat.sombre = {};
    rafraichirVignettes(); toast("Cache vidé"); return rendre();
  }
  if (el.hasAttribute("data-notifs-revenir")) { localStorage.removeItem("notifsEffacees"); toast("Notifications rétablies"); return rendre(); }
  if (el.hasAttribute("data-prefs-defaut")) {
    if (!(await confirmer({ titre: "Réinitialiser les préférences ?", texte: "Les interrupteurs et la largeur du menu de gauche reviennent comme au premier lancement.", bouton: "Réinitialiser" }))) return;
    for (const k of Object.keys(PREFS)) localStorage.removeItem("pref:" + k);
    localStorage.removeItem("directCartes"); localStorage.removeItem("largeurNav");
    etat.directCartes = true;
    document.documentElement.style.setProperty("--nav", "232px");
    document.querySelector(".app")?.classList.remove("nav-compacte");
    document.documentElement.classList.remove("sans-animations");
    toast("Préférences réinitialisées"); return rendre();
  }
  if (d.pref) {
    if (d.pref === "directCartes") { etat.directCartes = !etat.directCartes; localStorage.setItem("directCartes", etat.directCartes ? "oui" : "non"); }
    else localStorage.setItem("pref:" + d.pref, pref(d.pref) ? "non" : "oui");
    document.documentElement.classList.toggle("sans-animations", !pref("animations"));
    return rendre();
  }
  if (d.video) return choisirVideo(d.video);
  if (el.hasAttribute("data-reessayer")) {
    const f = ecranFiche();
    if (f) { etatEcran("Connexion à l'écran…", null); rechargerEcranFiche(f); }
    return;
  }
  if (d.copier) { await navigator.clipboard.writeText(d.copier).catch(() => {}); return toast("Commande copiée"); }
  if (d.g) return faireGeste(etat.machine, etat.tel, d.g, d.nom ? { nom: d.nom } : {});
  if (d.tester) return faireGeste(d.m, d.tester, "tester");
  if (d.retirer) { await invoke("retirer_serveur", { nom: d.retirer }); toast(`${d.retirer} retiré de l'app`); return lireFlotte(); }
  if (d.tuto) { const [g, v] = d.tuto.split(":"); etat.tuto[g] = v; etat.tuto.i = 0; return rendre(); }
  if (d.creerCertificat !== undefined) {
    toast("Création du certificat chez Apple…");
    try { const c = await invoke("creer_certificat"); toast(`Certificat créé : ${c.nom}`); } catch (e) { toast(String(e), 7000); }
    lireOutils(); lireApple(true);
  }
});
document.addEventListener("change", (ev) => {
  if (["cle-id", "cle-emetteur"].includes(ev.target.id)) verifierCle();
});
document.addEventListener("submit", async (ev) => {
  ev.preventDefault();
  if (ev.target.classList.contains("reglages-video")) {
    const form = ev.target, appliquer = ev.submitter?.dataset.appliquer === "oui", f = new FormData(form);
    const reglages = { h264: form.querySelector("[data-h264]").classList.contains("on") };
    for (const [, , , direct, cache] of CHAMPS_VIDEO) for (const c of [direct, cache]) { if (!c) continue; const v = String(f.get(c[0]) || "").trim().replace(",", "."); if (v) { if (isNaN(+v) || +v <= 0) return toast(`Valeur invalide : ${v}`, 5000); reglages[c[0]] = +v; } }
    if (appliquer && !(await confirmer({ titre: "Relancer les sessions ?", texte: "Les iPhones ouverts redémarrent un à un avec ces réglages (quelques secondes chacun).", bouton: "Relancer" }))) return;
    try {
      const r = await invoke("reglages_video", { machine: form.dataset.m, reglages, appliquer });
      toast(appliquer ? `Réglages enregistrés : ${r.relances} session${r.relances > 1 ? "s" : ""} relancée${r.relances > 1 ? "s" : ""}` : "Réglages enregistrés (au prochain démarrage de chaque iPhone)");
      if (appliquer) { etat.directs = {}; etat.sourcesDirect = {}; }
    } catch (e) { toast(String(e), 7000); }
    await lireFlotte(); return rendre();
  }
  const f = new FormData(ev.target);
  const bouton = ev.target.querySelector("button[type=submit]");
  if (ev.target.id === "ajout") {
    bouton.disabled = true; bouton.textContent = "Connexion SSH…";
    try { const r = await invoke("ajouter_serveur", { nom: f.get("nom"), hote: f.get("hote") }); toast(`${f.get("nom")} ajouté : ${r.iphones} iPhone(s)`); etat.proposerReseau = String(f.get("nom")).trim(); document.activeElement.blur(); ev.target.reset(); lireOutils(); }
    catch (e) { toast(String(e), 8000); }
    bouton.disabled = false; bouton.textContent = "Vérifier et ajouter";
    lireFlotte();
  } else if (ev.target.id === "renommer") {
    const { m, tel } = ev.target.dataset;
    const nom = String(f.get("nom") || "").trim();
    if (!nom || nom === tel) { etat.renommage = null; document.activeElement.blur(); return rendre(); }
    bouton.disabled = true;
    try {
      await invoke("renommer", { machine: m, tel, nom });
      toast(`${tel} s'appelle maintenant ${nom}`);
      etat.renommage = null; document.activeElement.blur();
      if (etat.vue === "tel") etat.tel = nom;
    } catch (e) { toast(String(e), 6000); bouton.disabled = false; return; }
    await lireFlotte();
  } else if (ev.target.id === "code") {
    const m = machinesOk().find((x) => x.machine === f.get("machine"));
    if (!m) return;
    bouton.disabled = true;
    try { await invoke("definir_code", { machine: m.machine, fichier: m.ferme.fichier_code || "~/.config/ios-remote/code", code: f.get("code") }); toast(`Code enregistré sur ${m.machine}`); document.activeElement.blur(); ev.target.reset(); }
    catch (e) { toast(String(e), 7000); }
    bouton.disabled = false;
    lireFlotte();
  }
});

// Fichier .p8 déposé sur la fenêtre
if (tauri && tauri.event) {
  tauri.event.listen("tauri://drag-enter", (e) => (e.payload?.paths || []).length && document.getElementById("depot")?.classList.add("survol"));
  tauri.event.listen("tauri://drag-leave", () => document.getElementById("depot")?.classList.remove("survol"));
  tauri.event.listen("tauri://drag-drop", (e) => {
    document.getElementById("depot")?.classList.remove("survol");
    const chemins = (e.payload && e.payload.paths) || [];
    if (!chemins.length) return; // un glissé dans la page (écran de l'iPhone…), pas un fichier
    const chemin = chemins.find((p) => p.toLowerCase().endsWith(".p8"));
    if (!chemin) return toast("Seul le fichier de clé Apple (AuthKey_….p8) se dépose ici");
    if (etat.vue !== "assistant" || etat.etape !== 1) aller("assistant", { etape: 1 });
    deposerCle(chemin);
  });
}

// ---------------------------------------------------------------- démarrage
lireForfaits();
if (WINDOWS) invoke("menu_icone", { ouvrir: tr("Ouvrir ios-scrcpy"), quitter: tr("Quitter") }).catch(() => {});
(async () => {
  // après ⌘R, la page d'avant passe avant la page demandée au lancement
  const [demandee, etapeDemandee] = localStorage.getItem("vueAvantRecharge") ? [] : (window.SCX_VUE || "").split(":");
  if (etapeDemandee && demandee === "assistant") etat.etape = +etapeDemandee;
  if (demandee === "essai2fa") setTimeout(() => fenetre2fa({ erreur: "-21669 - Code de validation incorrect", numeros: [[1, "+33 •• •• •• •• 00"]] }), 1500); // essai visuel
  if (etapeDemandee && demandee === "parametres") etat.onglet = etapeDemandee;
  lireFlotte(); // tout de suite : les iPhones n'attendent pas la lecture des outils
  await Promise.all([lireOutils(), lireAid(false)]);
  if (demandee === "assistant" && !etapeDemandee) { await lireFlotteEntiere(); const f = faitsAssistant(); aller("assistant", { etape: f.every(Boolean) ? -1 : f.findIndex((x) => !x) }); }
  else if (PAGES[demandee] && !["tel", "arrivee"].includes(demandee)) aller(demandee);
  else if (localStorage.getItem("vueAvantRecharge")) {
    // après ⌘R : la même page
    const v = JSON.parse(localStorage.getItem("vueAvantRecharge")); localStorage.removeItem("vueAvantRecharge");
    if (v.onglet) etat.onglet = v.onglet;
    if (v.vue === "tel") { aller("flotte"); await lireFlotteEntiere(); if (trouverTel(v.machine, v.tel)) aller("tel", { machine: v.machine, tel: v.tel }); }
    else aller(PAGES[v.vue] ? v.vue : "flotte", v.machine ? { machine: v.machine } : {});
  }
  else if (etat.outils && !etat.outils.apple && !etat.outils.serveurs) aller("assistant", { etape: 0 });
  else aller("flotte");
  if (["tel", "arrivee"].includes(demandee)) await lireFlotteEntiere(); else await lireFlotte();
  // Essais : SCX_VUE=tel ouvre le premier iPhone prêt, SCX_VUE=arrivee la première arrivée
  const t = telephones().find((x) => x.etat === "prêt" && (demandee !== "tel" || !etapeDemandee || x.nom === etapeDemandee));
  if (demandee === "tel" && t) aller("tel", { machine: t.machine, tel: t.nom });
  const a = arrivees()[0];
  if (demandee === "arrivee" && a) aller("arrivee", { arrivee: a.cle });
})();
setInterval(lireFlotte, 3000);
setInterval(rafraichirVignettes, 1500);
setInterval(majComptes, 1000);
setInterval(() => { if (etat.vue === "setup" && !document.hidden && (machineSetup()?.ferme.setup.en_cours || Date.now() / 1000 - (SU.lu[machineSetup()?.machine]?.recu || 0) > 5)) lireSetup(); }, 1000);
setInterval(() => etat.vue === "apple" && lireApple(false), 10000);
setInterval(() => etat.vue === "tel" && lireInfos(), 60000);
// Connectivité en direct : relue toutes les CONNECT_PAS ms tant que son panneau est ouvert sur la fiche affichée
const CONNECT_PAS = 2000;
setInterval(() => {
  if (etat.vue !== "tel" || document.hidden) return;
  const t = trouverTel(etat.machine, etat.tel), o = t && etat.boites[t.machine + "/" + t.nom];
  if (!t || t.etat !== "prêt" || t.signe === false || o?.panneau !== "connectivite" || o.connect?.erreur) return;
  lancerOutil(t, "connectivite_lire");
}, CONNECT_PAS);

// ---- barre latérale redimensionnable : glisser la séparation (en dessous de 120 px : icônes seules)
(() => {
  const app = document.querySelector(".app"), poignee = document.querySelector(".poignee-nav");
  if (!app || !poignee) return;
  const appliquer = (l) => {
    const compacte = l < 120;
    document.documentElement.style.setProperty("--nav", (compacte ? 64 : Math.min(360, Math.max(180, l))) + "px");
    app.classList.toggle("nav-compacte", compacte);
  };
  appliquer(+(localStorage.getItem("largeurNav") || 232));
  poignee.addEventListener("pointerdown", (e) => {
    e.preventDefault();
    poignee.setPointerCapture(e.pointerId);
    app.classList.add("redim");
    const bouger = (ev) => { appliquer(ev.clientX); localStorage.setItem("largeurNav", String(ev.clientX)); rendreNav(); placerAssistant(); };
    const fin = () => { app.classList.remove("redim"); poignee.removeEventListener("pointermove", bouger); poignee.removeEventListener("pointerup", fin); rendreNav(); };
    poignee.addEventListener("pointermove", bouger);
    poignee.addEventListener("pointerup", fin);
  });
  poignee.addEventListener("dblclick", () => { localStorage.setItem("largeurNav", "232"); appliquer(232); rendreNav(); });
})();
// ⌘R (Ctrl+R) : recharge l'app, sur la même page
document.addEventListener("keydown", (e) => {
  if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "r") {
    e.preventDefault();
    localStorage.setItem("vueAvantRecharge", JSON.stringify({ vue: etat.vue, machine: etat.machine, tel: etat.tel, onglet: etat.onglet }));
    location.reload();
  }
});
// Fond : grille de points discrète, qui s'allume autour de la souris et scintille doucement
(() => {
  const toile = document.createElement("canvas");
  toile.id = "fond-pixels";
  document.body.prepend(toile);
  const ctx = toile.getContext("2d");
  // derrière l'heure du téléphone : les mêmes points, recopiés par-dessus la bande qui cache ce qui défile dessous
  const haut = document.createElement("canvas"), ctxHaut = haut.getContext("2d");
  haut.id = "fond-heure";
  toile.after(haut);
  const PAS = 22, TAILLE = 2, RAYON = 170;
  let L = 0, H = 0, dpr = 1, sx = -1e4, sy = -1e4, cx = -1e4, cy = -1e4, actif = true;
  const taille = () => { dpr = devicePixelRatio || 1; L = innerWidth; H = innerHeight; toile.width = L * dpr; toile.height = H * dpr; ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    haut.width = L * dpr; haut.height = Math.round(haut.offsetHeight * dpr); };
  addEventListener("resize", taille); taille();
  addEventListener("pointermove", (e) => { sx = e.clientX; sy = e.clientY; });
  addEventListener("pointerleave", () => { sx = sy = -1e4; });
  let avant = 0;
  // Ondes d'éclat (réussite) : un anneau qui traverse la grille et allume les points sur son passage
  const ondes = [];
  window.ondeFond = (x, y, force = 1) => { if (pref("animations")) ondes.push({ x, y, t0: performance.now(), force }); };
  function image(t) {
    requestAnimationFrame(image);
    const voulu = pref("fondPixels");
    if (!voulu) { if (actif) { ctx.clearRect(0, 0, L, H); ctxHaut.clearRect(0, 0, haut.width, haut.height); actif = false; } return; }
    actif = true;
    if (document.hidden || t - avant < 15) return;
    avant = t;
    const anime = pref("animations");
    // le halo suit la souris avec un peu de retard (plus doux)
    cx += (sx - cx) * 0.5; cy += (sy - cy) * 0.5;
    ctx.clearRect(0, 0, L, H);
    const temps = anime ? t / 1000 : 0;
    const g = origineGrille();
    for (let i = ondes.length - 1; i >= 0; i--) if (t - ondes[i].t0 > 1100) ondes.splice(i, 1);
    for (let y = ((g.y % PAS) + PAS) % PAS; y < H; y += PAS) {
      for (let x = ((g.x % PAS) + PAS) % PAS; x < L; x += PAS) {
        const d = Math.hypot(x - cx, y - cy);
        let proche = d < RAYON ? (1 - d / RAYON) ** 2 : 0;
        for (const o of ondes) {
          const age = (t - o.t0) / 1100, rayon = age * 420 * o.force, ecart = Math.abs(Math.hypot(x - o.x, y - o.y) - rayon);
          if (ecart < 26) proche = Math.max(proche, (1 - ecart / 26) * (1 - age) * 1.4);
        }
        proche = Math.min(1, proche);
        // scintillement lent, propre à chaque point
        // deux ondes qui traversent la grille + quelques points qui scintillent en bleu
        const onde = anime ? (Math.sin(temps * 1.6 + x * 0.035 + y * 0.022) + Math.sin(temps * 0.9 - x * 0.018 + y * 0.04)) * 0.25 + 0.5 : 0.5;
        const graine = Math.sin(x * 12.9898 + y * 78.233) * 43758.5453 % 1;
        const eclat = anime ? Math.max(0, Math.sin(temps * 0.8 + graine * 60) - 0.93) * 9 : 0;
        const proche2 = Math.min(1, proche + eclat * 0.6);
        const a = 0.03 + onde * 0.07 + proche2 * 0.6;
        ctx.fillStyle = proche2 > 0.02 ? `rgba(${90 + 40 * proche2 | 0}, ${130 + 30 * proche2 | 0}, 255, ${a})` : `rgba(255,255,255,${a})`;
        const s = TAILLE + proche2 * 1.5;
        ctx.fillRect(x - s / 2, y - s / 2, s, s);
      }
    }
    if (haut.height) { ctxHaut.clearRect(0, 0, haut.width, haut.height); ctxHaut.drawImage(toile, 0, 0); }
  }
  requestAnimationFrame(image);
})();

// Éclat de réussite : une petite explosion de pixels (carrés nets, couleurs de l'app) au-dessus de tout,
// et une onde qui allume la grille du fond autour. eclat(élément) ou eclat(x, y).
(() => {
  const toile = document.createElement("canvas");
  toile.id = "eclats-pixels";
  document.body.append(toile);
  const ctx = toile.getContext("2d");
  let L = 0, H = 0, dpr = 1, tourne = false;
  const taille = () => { dpr = devicePixelRatio || 1; L = innerWidth; H = innerHeight; toile.width = L * dpr; toile.height = H * dpr; ctx.setTransform(dpr, 0, 0, dpr, 0, 0); };
  addEventListener("resize", taille); taille();
  const parts = [];
  const COULEURS = ["47,107,255", "90,140,255", "140,175,255", "95,207,128", "255,255,255"];
  let avant = 0;
  function image(t) {
    const dt = Math.min(40, t - (avant || t)); avant = t;
    ctx.clearRect(0, 0, L, H);
    for (let i = parts.length - 1; i >= 0; i--) {
      const p = parts[i];
      p.vie -= dt / p.duree;
      if (p.vie <= 0) { parts.splice(i, 1); continue; }
      p.vx *= 0.985; p.vy = p.vy * 0.985 + 0.0009 * dt; // freinage, petite gravité
      p.x += p.vx * dt; p.y += p.vy * dt;
      const s = p.taille * (0.6 + 0.4 * p.vie);
      ctx.fillStyle = `rgba(${p.c},${Math.min(1, p.vie * 1.6)})`;
      ctx.fillRect(Math.round(p.x - s / 2), Math.round(p.y - s / 2), Math.round(s), Math.round(s)); // pixels nets
    }
    if (parts.length) requestAnimationFrame(image); else { tourne = false; avant = 0; }
  }
  window.eclat = (a, b, force = 1) => {
    if (!pref("animations")) return;
    let x = a, y = b;
    if (a instanceof Element) { const r = a.getBoundingClientRect(); if (!r.width) return; x = r.left + r.width / 2; y = r.top + r.height / 2; force = b ?? 1; }
    const n = Math.round(34 * force);
    for (let i = 0; i < n; i++) {
      const angle = Math.random() * Math.PI * 2, vitesse = (0.12 + Math.random() * 0.32) * (0.7 + force * 0.3);
      parts.push({ x, y, vx: Math.cos(angle) * vitesse, vy: Math.sin(angle) * vitesse - 0.05, vie: 1,
        duree: 650 + Math.random() * 650, taille: 2 + Math.round(Math.random() * 2), c: COULEURS[(Math.random() * COULEURS.length) | 0] });
    }
    // une étincelle centrale plus grosse, qui s'éteint vite
    for (let i = 0; i < 4; i++) parts.push({ x, y, vx: (Math.random() - .5) * .08, vy: (Math.random() - .5) * .08, vie: 1, duree: 260, taille: 5, c: "255,255,255" });
    window.ondeFond?.(x, y, force);
    if (!tourne) { tourne = true; requestAnimationFrame(image); }
  };
})();
// Mise en route : éclat quand une étape (ou une ligne du compte Apple) passe à « faite », petit éclat quand on avance
function eclatsAssistant() {
  if (etat.vue !== "assistant") return;
  const f = faitsAssistant();
  const lignes = [...document.querySelectorAll(".aid-ligne")].map((l) => [l.querySelector(".txt b")?.textContent, l.classList.contains("fait"), l]);
  if (etat.faitsAvant) f.forEach((fait, i) => { if (fait && !etat.faitsAvant[i]) eclat(document.querySelector(`.assistant .etapes a[data-etape="${i}"] .num`)); });
  if (etat.lignesAvant) for (const [nom, fait, l] of lignes) if (fait && etat.lignesAvant[nom] === false) eclat(l.querySelector(".coche"), 0.8);
  etat.faitsAvant = f;
  etat.lignesAvant = Object.fromEntries(lignes.map(([n, fait]) => [n, fait]));
}
document.addEventListener("click", (e) => {
  const b = e.target.closest(".assistant .actions [data-etape]");
  if (b && b.classList.contains("prim")) eclat(b, 0.45);
}, true);
// Barre de titre : toute la bande du haut (hauteur des boutons de macOS) déplace la fenêtre, comme une fenêtre
// classique ; un double-clic l'agrandit. Les boutons, liens, champs et écrans gardent leurs clics.
(() => {
  if (WINDOWS) return; // la fenêtre y a sa vraie barre de titre
  const HAUT = 40;
  const libre = (e) => e.button === 0 && e.clientY <= HAUT && !e.target.closest("button, a, input, select, textarea, iframe, label, [data-deroulant], .interrupteur, .menu-ctx, .modale, [contenteditable='true'], [contenteditable='plaintext-only']");
  const fenetre = () => window.__TAURI__?.window?.getCurrentWindow?.();
  document.addEventListener("mousedown", (e) => {
    if (!libre(e) || e.detail > 1) return;
    e.preventDefault();
    fenetre()?.startDragging().catch(() => {});
  });
  document.addEventListener("dblclick", (e) => {
    if (!libre(e)) return;
    fenetre()?.toggleMaximize().catch(() => {});
  });
})();

// Le clavier va au téléphone de la fiche : son écran prend le clavier au survol et au clic
// (son propre clic est bloqué par le toucher), sauf si un champ de l'app est en cours de saisie.
(() => {
  const donner = (e) => {
    const f = e.target.closest?.(".cadre")?.querySelector("iframe");
    if (!f) return;
    const a = document.activeElement;
    if (a && a !== f && (a.matches?.("input, textarea, select") || a.isContentEditable)) return;
    try { f.contentWindow?.focus(); } catch (_) {}
  };
  document.addEventListener("mousedown", donner, true);
  document.addEventListener("mouseover", donner, true);
})();

// « Connexion à l'écran… » affiché alors que l'écran tourne déjà (message de la session arrivé avant, ou
// iPhone déverrouillé sans nouvelle image) : on redemande son état à l'écran chaque seconde tant que ça dure.
setInterval(() => {
  const v = document.querySelector(".cadre .voile");
  if (!v || v.hidden || !/connexion/i.test(v.textContent)) return;
  if (document.querySelector(".cadre .place-ecran")) return messageVue({ scx_demande: true });
  try { document.querySelector(".cadre iframe")?.contentWindow?.postMessage({ scx_demande: true }, "*"); } catch (_) {}
}, 1000);

// Retour / suivant : boutons latéraux de la souris (3 et 4) et balayage horizontal à deux doigts du trackpad
document.addEventListener("mouseup", (e) => {
  if (e.button === 3 || e.button === 4) { e.preventDefault(); naviguer(e.button === 3 ? -1 : 1); }
});
document.addEventListener("mousedown", (e) => { if (e.button === 3 || e.button === 4) e.preventDefault(); });
(() => {
  let cumul = 0, dernier = 0, bloque = 0;
  const defilableX = (el) => { for (; el && el !== document.body; el = el.parentElement) { if (el.scrollWidth > el.clientWidth + 2 && getComputedStyle(el).overflowX !== "hidden") return true; } return false; };
  addEventListener("wheel", (e) => {
    if (Math.abs(e.deltaX) <= Math.abs(e.deltaY) * 1.5 || e.target.closest?.("iframe") || defilableX(e.target)) return;
    const t = performance.now();
    if (t < bloque) return;
    if (t - dernier > 250) cumul = 0;
    dernier = t; cumul += e.deltaX;
    if (Math.abs(cumul) > 140) { naviguer(cumul < 0 ? -1 : 1); cumul = 0; bloque = t + 700; }
  }, { passive: true });
})();

// Mise à jour d'un serveur depuis la flèche bleue du menu : il télécharge le code de cette version et le compile
const majServeurDispo = (m) => !WEB && m.ok && m.hote && etat.version?.empreinte && m.ferme?.empreinte !== etat.version.empreinte;
etat.majSrv = {};
if (tauri) {
  invoke("version_app").then((v) => { etat.version = v; rendre(); }).catch(() => {});
  tauri.event?.listen("maj_serveur", (e) => { const p = e.payload || {}; if (etat.majSrv[p.machine]) { etat.majSrv[p.machine] = { texte: p.texte, pct: Math.max(etat.majSrv[p.machine].pct || 0, p.pct ?? 0) }; rendre(); } });
}
document.addEventListener("click", async (ev) => {
  const b = ev.target.closest("[data-maj-serveur]");
  if (!b) return;
  ev.preventDefault(); ev.stopPropagation();
  const machine = b.dataset.majServeur;
  if (etat.majSrv[machine]) return toast(`${machine} : ${etat.majSrv[machine].pct} % · ${etat.majSrv[machine].texte}`);
  etat.majSrv[machine] = { texte: "téléchargement du code", pct: 0 };
  toast(`Mise à jour de ${machine} : quelques minutes (compilation sur le serveur)`);
  rendre();
  try {
    toast(await invoke("mettre_a_jour_serveur", { machine }), 6000);
    etat.majSrv[machine] = { texte: "à jour", pct: 100 };
    rendre();
    // l'éclat de pixels de la Mise en route, sur le disque plein
    requestAnimationFrame(() => { const el = document.querySelector(`[data-maj-serveur="${CSS.escape(machine)}"]`); if (el) eclat(el, 0.9); });
    await new Promise((r) => setTimeout(r, 2500));
  } catch (e) { toast(`${machine} : ${e}`, 9000); }
  delete etat.majSrv[machine];
  lireFlotte();
}, true);

// Nouvelle version sur GitHub : au démarrage, toutes les 30 min, et quand la fenêtre revient. Sous Windows, fermer l'app
// la range près de l'heure sans la quitter : elle ne se croyait « rouverte » qu'au bout de 6 h, et le bouton manquait.
async function verifierMaj(demandee = false) {
  if (!tauri || verifierMaj.enCours || (!demandee && Date.now() - (verifierMaj.lu || 0) < 10 * 60000)) return;
  verifierMaj.enCours = true; verifierMaj.lu = Date.now();
  if (demandee) { etat.majErreur = ""; rendre(); }
  try { etat.maj = await invoke("verifier_maj"); etat.majErreur = ""; }
  catch (e) { etat.majErreur = String(e); verifierMaj.lu = 0; }
  verifierMaj.enCours = false;
  rendreNav();
  if (etat.vue === "parametres") rendre();
}
setTimeout(verifierMaj, 4000); setInterval(verifierMaj, 30 * 60000);
document.addEventListener("visibilitychange", () => { if (!document.hidden) verifierMaj(); });
addEventListener("focus", () => verifierMaj());
document.addEventListener("click", (e) => { if (e.target.closest("[data-chercher-maj]")) verifierMaj(true); });
function prefVersion() {
  const m = etat.maj, dit = verifierMaj.enCours ? "Recherche d'une nouvelle version…"
    : etat.majErreur ? `Impossible de savoir s'il y a une nouvelle version : ${esc(etat.majErreur)}`
    : m?.disponible ? `La ${esc(m.version)} est sortie.` : m ? "C'est la dernière version." : "";
  const bouton = !tauri || etat.majApp ? "" : m?.disponible ? `<button class="btn bleu" data-maj>${ic("fleche-bas")}Mettre à jour</button>`
    : `<button class="btn" data-chercher-maj ${verifierMaj.enCours ? "disabled" : ""}>${ic("relance")}Rechercher</button>`;
  return `<div class="pref"><div><b>Version</b><p>ios-scrcpy ${esc(etat.numeroVersion || "—")}${dit ? `<br>${dit}` : ""}</p></div>${bouton}</div>`;
}

// ---------------------------------------------------------------- aide à distance
// Journaux envoyés au développeur (chiffrés) et vérifications qu'il demande : seulement si la personne l'accepte.
// La question est posée une fois, au lancement ; la réponse se change dans Paramètres › Général.
const DEMANDES_DIAG = { etat: "état de la ferme et de l'ordinateur", interface: "affichage de l'app", iphones: "état des iPhones branchés", version: "version de l'app", video: "mode d'image d'un iPhone changé", relancer_session: "session d'un iPhone relancée" };
const ENVOYE_DIAG = `<ul class="liste-diag"><li>Envoyé : les journaux de l'app et de la ferme de cet ordinateur (erreurs, vitesse de l'image, noms des iPhones), son modèle et sa carte graphique.</li>
  <li>Le développeur peut aussi demander des vérifications, changer le mode d'image d'un iPhone ou relancer sa session. L'app te le dit à chaque fois.</li>
  <li>Jamais : l'écran des iPhones, ce que tu tapes, tes codes, mots de passe, comptes ou fichiers.</li></ul>`;
async function lireDiag() { try { etat.diag = await invoke("diagnostic_etat"); } catch { etat.diag = null; } }
async function choisirDiag(oui) {
  try { etat.diag = await invoke("diagnostic_choisir", { oui }); if (oui) rapportInterface(); }
  catch (e) { toast(String(e), 9000); await lireDiag(); }
  if (etat.vue === "parametres") rendre();
}
function demanderDiag() {
  if (document.getElementById("modale-diag")) return;
  const fond = document.createElement("div");
  fond.className = "modale-fond"; fond.id = "modale-diag";
  fond.innerHTML = `<div class="modale modale-diag" role="dialog" aria-modal="true"><h3>Autoriser l'aide à distance ?</h3>
    <p>Si quelque chose ne marche pas, le développeur d'ios-scrcpy pourra voir pourquoi, sans que tu aies rien à lui envoyer.</p>
    ${ENVOYE_DIAG}
    <p class="petit-diag">Chiffré, effacé au bout de 14 jours. Tu peux changer d'avis à tout moment dans Paramètres › Général. L'app marche pareil si tu refuses.</p>
    <div class="actions"><button class="btn" data-diag-choix="non">Refuser</button><button class="btn prim" data-diag-choix="oui">Autoriser</button></div></div>`;
  document.body.appendChild(fond);
}
document.addEventListener("click", (e) => {
  const b = e.target.closest("[data-diag-choix]");
  if (!b) return;
  document.getElementById("modale-diag")?.remove();
  choisirDiag(b.dataset.diagChoix === "oui");
});
function panneauDiag() {
  const d = etat.diag;
  if (!tauri || !d) return "";
  const oui = d.choix === "oui";
  const suivi = !oui ? "" : `<p>Numéro à donner au développeur : <b class="selectionnable" data-brut>${esc(d.numero)}</b></p>
    <p>${d.erreur ? `Dernier envoi raté : ${esc(d.erreur)}` : d.dernier_envoi ? `Dernier envoi : ${new Date(d.dernier_envoi * 1000).toLocaleTimeString()}` : "Premier envoi en cours…"}</p>
    ${(d.demandes || []).slice(0, 5).map((x) => `<p>${new Date(x.heure * 1000).toLocaleTimeString()} · ${esc(DEMANDES_DIAG[x.op] || x.op)}${x.tel ? ` · ${esc(x.tel)}` : ""}</p>`).join("")}`;
  return `<div class="panneau prefs"><div class="pref"><div><b>Aide à distance</b>${ENVOYE_DIAG}${suivi}</div>
    <button class="interrupteur ${oui ? "on" : ""}" data-diag-choix="${oui ? "non" : "oui"}" role="switch" aria-checked="${oui}"><i></i></button></div></div>`;
}
// Ce que voit la page : la carte graphique qui dessine, le décodage vidéo par le matériel, l'écran
async function rapportInterface() {
  const r = { fenetre: `${innerWidth}×${innerHeight}`, ecran: `${screen.width}×${screen.height}`, pixels: devicePixelRatio, fils: navigator.hardwareConcurrency, vue: etat.vue, agent: navigator.userAgent };
  try {
    const gl = document.createElement("canvas").getContext("webgl"), x = gl?.getExtension("WEBGL_debug_renderer_info");
    r.carte = gl ? gl.getParameter(x ? x.UNMASKED_RENDERER_WEBGL : gl.RENDERER) : "pas de WebGL";
  } catch (e) { r.carte = String(e); }
  for (const [nom, codec] of [["hevc", "hvc1.1.6.L153.B0"], ["h264", "avc1.640033"]]) {
    r[nom] = {};
    for (const mode of ["prefer-hardware", "prefer-software"]) {
      try { r[nom][mode] = typeof VideoDecoder === "function" ? !!(await VideoDecoder.isConfigSupported({ codec, codedWidth: 1136, codedHeight: 2464, hardwareAcceleration: mode })).supported : "WebCodecs absent"; }
      catch (e) { r[nom][mode] = String(e.message || e); }
    }
  }
  noter(`affichage : ${JSON.stringify(r)}`);
  const tels = telephones().map((t) => [t.machine, t.nom, t.etat, t.video, t.ios].filter(Boolean).join(" · "));
  if (tels.length) noter(`iPhones : ${tels.join(" | ")}`);
}
tauri?.event?.listen("diag_interface", rapportInterface);
tauri?.event?.listen("diag_demande", async (e) => {
  toast(`Aide à distance : ${DEMANDES_DIAG[e.payload?.op] || e.payload?.op}`, 6000);
  await lireDiag(); if (etat.vue === "parametres") rendre();
});
setInterval(() => { if (etat.vue === "parametres" && etat.diag?.choix === "oui") lireDiag().then(rendre); }, 10000);
if (tauri) lireDiag().then(() => { if (etat.diag && !etat.diag.choix) demanderDiag(); });
setTimeout(rapportInterface, 8000);

// Mise à jour de l'app elle-même : téléchargée, vérifiée, remplacée, puis rouverte (la ferme de ce Mac repart avec)
tauri?.event?.listen("maj_app", (e) => { if (etat.majApp) { etat.majApp = { texte: e.payload?.texte || "", pct: Math.max(etat.majApp.pct, e.payload?.pct ?? 0) }; rendreNav(); } });
document.addEventListener("click", async (e) => {
  if (!e.target.closest("[data-maj]") || !etat.maj?.disponible || etat.majApp) return;
  e.preventDefault(); e.stopPropagation();
  etat.majApp = { texte: "recherche de la version", pct: 0 }; rendreNav();
  try {
    const r = await invoke("mettre_a_jour_app");
    toast(r.deplacee ? `Version ${r.version} installée dans ${r.cible} : l'app se rouvre de là` : `Version ${r.version} installée : l'app se rouvre`, 8000);
  } catch (err) {
    delete etat.majApp; rendreNav();
    toast(`Mise à jour impossible : ${err}`, 10000);
    // dernier recours : la page de la version, pour la télécharger soi-même
    if (etat.maj.page) ouvrirLien(etat.maj.page);
  }
}, true);

// « Tout tester » : panneau en bas avec les étapes. Le test se fait en un seul appel (~20 s) : les étapes
// tournent ensemble avec le temps écoulé, puis chacune prend son résultat, l'une après l'autre.
const ETAPES_TEST = [
  ["wda", "cle", "WDA", (r) => (r.ok ? "répond" : "ne répond pas")],
  ["doigt", "direct", "Doigt HID", (r) => (r.ok ? "branché" : "absent")],
  ["deverrouillage", "ouvert", "Déverrouillage par code", (r) => (r.ms != null ? (r.ms / 1000).toFixed(1) + " s" : r.ok ? "fait" : "raté")],
  ["image", "appareil", "Image de l'écran", (r) => (r.ms != null ? r.ms + " ms" : r.ok ? "reçue" : "aucune")],
];
let minuteurTests;
function panneauTests(nom, r, erreur) {
  let p = document.querySelector(".panneau-tests");
  if (!r && !erreur) {
    p?.remove();
    document.body.insertAdjacentHTML("beforeend", `<div class="panneau-tests" role="status"><div class="tete-tests">${ic("test")}<b>Test de ${esc(nom)}</b><span class="chrono">0 s</span><button class="fermer-tests" aria-label="Fermer">${ic("croix")}</button></div>
      ${ETAPES_TEST.map(([k, icone, titre]) => `<div class="etape-test" data-k="${k}"><span class="ico">${ic(icone)}</span><span class="nom-etape">${titre}</span><span class="res">${ic("relance", "tourne")}</span></div>`).join("")}</div>`);
    p = document.querySelector(".panneau-tests");
    const debut = Date.now();
    clearInterval(minuteurTests);
    minuteurTests = setInterval(() => { const c = p.querySelector(".chrono"); if (c && !p.dataset.fini) c.textContent = Math.round((Date.now() - debut) / 1000) + " s"; }, 500);
    return;
  }
  if (!p) return;
  clearInterval(minuteurTests);
  p.dataset.fini = "1";
  let ko = 0;
  ETAPES_TEST.forEach(([k, , , d], i) => setTimeout(() => {
    const e = p.querySelector(`[data-k="${k}"]`), x = r?.[k];
    const ok = !!x?.ok;
    if (!ok) ko++;
    e.classList.add(ok ? "ok" : "bad");
    e.querySelector(".res").innerHTML = `<small>${esc(x ? d(x) : erreur || "pas testé")}</small>${ic(ok ? "coche" : "croix")}`;
    if (i === ETAPES_TEST.length - 1) {
      p.querySelector(".chrono").textContent = ko ? `${ko} en échec` : "tout est bon";
      p.classList.add(ko ? "echec" : "reussi");
      if (!ko) setTimeout(() => fermerPanneauTests(p), 5000);
    }
  }, 140 * i));
}
function fermerPanneauTests(p = document.querySelector(".panneau-tests")) {
  if (!p || p.classList.contains("sortie")) return;
  p.classList.add("sortie");
  p.animate([{ opacity: 1, transform: "translate(-50%, 0)" }, { opacity: 0, transform: "translate(-50%, 12px)" }], { duration: 160, easing: "ease-in" }).onfinish = () => p.remove();
}
document.addEventListener("click", (e) => { if (e.target.closest(".fermer-tests")) fermerPanneauTests(); });

// Suivi en temps réel d'une action longue : chaque état de la ferme s'ajoute au fil de l'eau, avec le temps
// écoulé, jusqu'à « prêt » (ou « arrêté »). Le panneau reste en cas d'échec.
const SUIVIS = {
  relancer: "Relance de WDA", relancer_session: "Relance de la session", relancer_usb: "Relance de la prise USB",
  ouvrir: "Démarrage de la session", fermer: "Débranchement propre",
};
const LIBELLES_ETAT = { "arrêt": "Session arrêtée", "débranché": "Liaison USB perdue", "en file": "En file (un démarrage à la fois)",
  "démarrage": "Démarrage", "prêt": "Prêt", "échec": "Échec", "attend Apple": "Attend Apple", "recherche": "Recherche sur l'USB",
  "en panne": "En panne", "fermé": "Session fermée", "clignote": "Branchement instable" };
// Message de la ferme sans le compte à rebours ni le chemin du journal (sinon une ligne par seconde)
const messageSuivi = (m) => (m || "").replace(/\s*\(journal[^)]*\)\.?/g, "").replace(/\s*·\s*nouvel essai dans [\d.]+ s/g, "").trim();
const suivisEnCours = {};
function suivreAction(machine, nom, action, appel) {
  const cle = machine + "/" + nom;
  suivisEnCours[cle]?.fin("remplacé");
  document.querySelector(`.panneau-suivi[data-cle="${CSS.escape(cle)}"]`)?.remove();
  document.body.insertAdjacentHTML("beforeend", `<div class="panneau-tests panneau-suivi" data-cle="${esc(cle)}" role="status"><div class="tete-tests">${ic("relance", "tourne")}<b>${esc(SUIVIS[action])} · ${esc(nom)}</b><span class="chrono">0 s</span><button class="fermer-tests" aria-label="Fermer">${ic("croix")}</button></div><div class="lignes-suivi"></div></div>`);
  const p = document.querySelector(`.panneau-suivi[data-cle="${CSS.escape(cle)}"]`), lignes = p.querySelector(".lignes-suivi");
  const debut = Date.now(), t0 = () => ((Date.now() - debut) / 1000).toFixed(1) + " s";
  let derniere = null, vuAutre = false, repondu = false, fini = false;
  const ajouter = (texte, detail = "") => {
    if (derniere) { derniere.classList.remove("suivi-actif"); derniere.classList.add("ok"); derniere.querySelector(".res").innerHTML = ic("coche"); }
    lignes.insertAdjacentHTML("beforeend", `<div class="etape-test suivi-actif"><span class="h">${t0()}</span><span class="nom-etape">${esc(texte)}${detail ? `<small>${esc(detail)}</small>` : ""}</span><span class="res">${ic("relance", "tourne")}</span></div>`);
    derniere = lignes.lastElementChild; lignes.scrollTop = lignes.scrollHeight;
  };
  const terminer = (ok, texte) => {
    if (fini) return; fini = true; clearInterval(minuteur); delete suivisEnCours[cle];
    if (derniere) { derniere.classList.remove("suivi-actif"); derniere.classList.add(ok ? "ok" : "bad"); derniere.querySelector(".res").innerHTML = ic(ok ? "coche" : "croix"); }
    lignes.insertAdjacentHTML("beforeend", `<div class="etape-test ${ok ? "ok" : "bad"}"><span class="h">${t0()}</span><span class="nom-etape"><b>${esc(texte)}</b></span><span class="res">${ic(ok ? "coche" : "alerte")}</span></div>`);
    p.querySelector(".tete-tests svg").outerHTML = ic(ok ? "coche" : "alerte");
    p.classList.add(ok ? "reussi" : "echec"); p.querySelector(".chrono").textContent = t0();
    if (ok) setTimeout(() => fermerPanneauTests(p), 6000);
  };
  suivisEnCours[cle] = { fin: (x) => terminer(false, x) };
  ajouter("Demande envoyée à " + machine);
  let signature = "";
  const minuteur = setInterval(async () => {
    if (fini) return;
    p.querySelector(".chrono").textContent = Math.round((Date.now() - debut) / 1000) + " s";
    let t;
    try { const f = await invoke("flotte"); etat.flotte = f; t = telephones(machine).find((x) => x.nom === nom); } catch { return; }
    if (!t || fini) return;
    const msg = messageSuivi(t.message);
    // En panne : l'action n'a pas abouti ; la ferme réessaie seule, le suivi s'arrête là avec la raison
    if (t.etat === "en panne" && vuAutre) {
      const essai = (t.message || "").match(/nouvel essai dans ([\d.]+) s/);
      return terminer(false, `En panne : ${msg.replace(/^arrêtée au démarrage : /, "") || "raison inconnue"}${essai ? ` · la ferme réessaie seule dans ${essai[1]} s` : ""}`);
    }
    const sig = [t.etat, t.etape, msg].join("|");
    if (sig !== signature) {
      signature = sig;
      // « Prêt » qui termine l'action : écrit une seule fois, par terminer
      const finale = t.etat === "prêt" && action !== "fermer";
      if ((t.etat !== "prêt" || vuAutre) && !finale) {
        const nomEtat = LIBELLES_ETAT[t.etat] || (t.etat.charAt(0).toUpperCase() + t.etat.slice(1));
        const texte = t.etat === "démarrage" && t.etape ? `${nomEtat} · ${ETAPES_DEMARRAGE[t.etape - 1] || "étape " + t.etape}` : nomEtat;
        ajouter(texte, t.etat === "démarrage" ? "" : msg);
      }
      if (t.etat !== "prêt") vuAutre = true;
    }
    if (action === "fermer" && (!t.voulu || t.etat === "arrêt")) terminer(true, "Session arrêtée : tu peux débrancher l'iPhone");
    else if (action !== "fermer" && t.etat === "prêt" && (vuAutre || (action === "relancer" && repondu))) terminer(true, "Prêt");
    else if (t.etat === "échec") terminer(false, t.message || "Échec");
    else if (Date.now() - debut > 150000) terminer(false, "Toujours pas prêt après 2 min 30 : regarde le journal de l'iPhone");
  }, 800);
  appel.then(() => { repondu = true; if (action === "relancer") ajouter("WDA relancé par la session"); })
    .catch((e) => terminer(false, String(e)));
}

// Langue de l'interface : rechargée sur la même page
document.addEventListener("click", (e) => {
  const b = e.target.closest("[data-langue]");
  if (!b) return;
  localStorage.setItem("pref:langue", b.dataset.langue);
  localStorage.setItem("vueAvantRecharge", JSON.stringify({ vue: etat.vue, machine: etat.machine, tel: etat.tel, onglet: etat.onglet }));
  location.reload();
});
// Mise en route : passer le compte Apple (pas de WDA, CoreDevice seul)
document.addEventListener("click", (e) => {
  if (!e.target.closest("[data-passer-apple]")) return;
  localStorage.setItem("scx-apple-passee", "1");
  aller("assistant", { etape: 2 });
});
// Suivi en direct d'une action sur toute une ferme (relance, démarrage, USB, tunnel) : une ligne par iPhone avec son
// état du moment, jusqu'à ce que tous soient prêts (ou en attente d'Apple, débranchés : rien à attendre d'eux)
const TITRES_FERME = { ferme_relancer: "Relance de la ferme", ferme_demarrer: "Démarrage de la ferme", usb_relancer: "Relance de l'USB", tunnel_relancer: "Relance du tunnel" };
function suivreFerme(machine, action) {
  const cle = "ferme/" + machine;
  document.querySelector(`.panneau-suivi[data-cle="${CSS.escape(cle)}"]`)?.remove();
  document.body.insertAdjacentHTML("beforeend", `<div class="panneau-tests panneau-suivi" data-cle="${esc(cle)}" role="status"><div class="tete-tests">${ic("relance", "tourne")}<b>${esc(TITRES_FERME[action])} · ${esc(machine)}</b><span class="chrono">0 s</span><button class="fermer-tests" title="Fermer">${ic("croix")}</button></div><div class="lignes-suivi"></div></div>`);
  const p = document.querySelector(`.panneau-suivi[data-cle="${CSS.escape(cle)}"]`), lignes = p.querySelector(".lignes-suivi");
  p.querySelector(".fermer-tests").onclick = () => fermerPanneauTests(p);
  const debut = Date.now(), dt = () => Math.round((Date.now() - debut) / 1000) + " s";
  let fini = false, reponse = "", vuArret = action !== "ferme_relancer" && action !== "ferme_demarrer";
  const ligne = (nom, ok, etatTxt, detail, ton) => `<div class="etape-test ${ton}"><span class="nom-etape"><b>${esc(nom)}</b><small>${esc(etatTxt)}${detail ? " · " + esc(detail) : ""}</small></span><span class="res">${ok === true ? ic("coche") : ok === false ? ic("alerte") : ok === "neutre" ? ic("sablier") : ic("relance", "tourne")}</span></div>`;
  const terminer = (ok, texte) => {
    if (fini) return; fini = true; clearInterval(minuteur);
    p.querySelector(".tete-tests svg").outerHTML = ic(ok ? "coche" : "alerte");
    p.classList.add(ok ? "reussi" : "echec"); p.querySelector(".chrono").textContent = dt();
    lignes.insertAdjacentHTML("beforeend", `<div class="etape-test ${ok ? "ok" : "bad"}"><span class="nom-etape"><b>${esc(texte)}</b></span></div>`);
    if (ok) setTimeout(() => fermerPanneauTests(p), 8000);
  };
  const minuteur = setInterval(async () => {
    if (fini) return;
    p.querySelector(".chrono").textContent = dt();
    let m;
    try { etat.flotte = await invoke("flotte"); m = etat.flotte.find((x) => x.machine === machine); } catch { return; }
    if (!m || fini || m.retard) return;
    if (!m.ok) { vuArret = true; lignes.innerHTML = ligne("Ferme", null, "redémarre…", "", "suivi-actif"); return; }
    const tels = (m.ferme.telephones || []).filter((t) => t.voulu !== false);
    if (!tels.length) { lignes.innerHTML = ligne("Ferme", true, "en marche", "aucun iPhone", "ok"); if (vuArret) terminer(true, "Ferme en marche"); return; }
    const attente = (t) => ["attend Apple", "débranché"].includes(t.etat);
    lignes.innerHTML = tels.map((t) => {
      const nomEtat = LIBELLES_ETAT[t.etat] || (t.etat.charAt(0).toUpperCase() + t.etat.slice(1));
      const txt = t.etat === "démarrage" && t.etape ? `${nomEtat} · ${ETAPES_DEMARRAGE[t.etape - 1] || "étape " + t.etape}` : nomEtat;
      const ok = t.etat === "prêt" ? true : ["en panne", "échec"].includes(t.etat) ? false : attente(t) ? "neutre" : null;
      return ligne(t.nom, ok, txt, t.etat === "démarrage" ? "" : messageSuivi(t.message), ok === true ? "ok" : ok === false ? "bad" : ok === null ? "suivi-actif" : "");
    }).join("");
    if (tels.some((t) => t.etat !== "prêt")) vuArret = true;
    const restants = tels.filter((t) => !["prêt", "en panne", "échec"].includes(t.etat) && !attente(t));
    if (vuArret && !restants.length) {
      const pannes = tels.filter((t) => ["en panne", "échec"].includes(t.etat)).length, prets = tels.filter((t) => t.etat === "prêt").length;
      terminer(!pannes, pannes ? `${prets} prêt${prets > 1 ? "s" : ""}, ${pannes} en panne` : `${prets} iPhone${prets > 1 ? "s" : ""} prêt${prets > 1 ? "s" : ""}${reponse ? " · " + reponse : ""}`);
    } else if (Date.now() - debut > 240000) terminer(false, "Toujours pas fini après 4 min : regarde le journal de la ferme");
  }, 1000);
  return { repondu: (t) => { reponse = ""; void t; }, echec: (t) => terminer(false, t) };
}
// Nouvel iPhone en attente d'accord : l'ajouter à la ferme, ou l'ignorer pour toujours
document.addEventListener("click", async (e) => {
  const b = e.target.closest("[data-arrivee-oui], [data-arrivee-non]");
  if (!b) return;
  e.preventDefault(); e.stopPropagation();
  const ajouter = b.hasAttribute("data-arrivee-oui"), cle = b.getAttribute(ajouter ? "data-arrivee-oui" : "data-arrivee-non");
  const a = arrivees().find((x) => x.cle === cle);
  if (!a) return;
  b.disabled = true;
  try {
    await invoke("arrivee", { machine: a.machine, udid: a.udid || a.adoption?.udid, ajouter });
    toast(ajouter ? `${a.nom || "L'iPhone"} : ajout à la ferme lancé` : `${a.nom || "L'iPhone"} ignoré : il ne sera plus proposé`);
  } catch (err) { toast(String(err), 6000); b.disabled = false; }
  await lireFlotte(); rendre();
}, true);

// Arrivée : refaire apparaître « Se fier » sur l'iPhone
document.addEventListener("click", async (e) => {
  const b = e.target.closest("[data-redemander-confiance]");
  if (!b) return;
  e.preventDefault(); e.stopPropagation();
  const a = arrivees().find((x) => x.cle === b.dataset.redemanderConfiance);
  if (!a) return;
  b.disabled = true;
  try {
    await invoke("redemander_confiance", { machine: a.machine, udid: a.udid || a.adoption?.udid });
    toast("« Se fier » redemandé : l'iPhone quitte l'USB quelques secondes puis la question réapparaît (iPhone déverrouillé)");
    eclat(b, 0.5);
  } catch (err) { toast(String(err), 6000); }
  setTimeout(() => { b.disabled = false; }, 3000);
}, true);

// Œil du mot de passe : afficher / masquer
document.addEventListener("click", (e) => {
  const b = e.target.closest("[data-voir-mdp]");
  if (!b) return;
  e.preventDefault();
  const champ = b.parentElement.querySelector("input");
  const voir = champ.type === "password";
  champ.type = voir ? "text" : "password";
  b.innerHTML = ic(voir ? "oeil" : "oeil_ouvert");
  b.title = voir ? "Masquer le mot de passe" : "Afficher le mot de passe";
  champ.focus();
}, true);

// Mise en route, compte Apple : identifiant ou clé d'API
document.addEventListener("click", (e) => {
  const b = e.target.closest("[data-mode-apple]");
  if (!b) return;
  e.preventDefault();
  etat.modeApple = b.dataset.modeApple;
  rendre();
}, true);
