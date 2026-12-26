// Fonctions de ui/app.js sans navigateur ni Tauri : toute l'interface est chargée dans un contexte vm (DOM inerte,
// faux Tauri qui rend la flotte d'essai), puis ses fonctions sont appelées sur le JSON de la ferme
// (essais/donnees/api-ferme.json, le même que vérifient les essais Rust de /api/ferme).
import { test } from "node:test";
import assert from "node:assert/strict";
import { app, fauxTauri, donnee } from "./banc.mjs";

const flotte = (ferme = donnee("api-ferme.json"), autres = []) => [{ machine: "Ce Mac", hote: "", ok: true, ferme }, ...autres];

async function charger(options = {}) {
  const tauri = fauxTauri({ trace_ui: null, flotte: options.flotte || flotte(), ...(options.reponses || {}) });
  const ctx = await app({ tauri, stock: options.stock || {} });
  const js = (code) => ctx.executer(code);
  return { ctx, js, tauri };
}

test("échappement HTML et clés d'iPhone (mêmes clés que la ferme)", async () => {
  const { js } = await charger();
  const esc = js("esc");
  assert.equal(esc(`<a href="x">l'été & co</a>`), "&lt;a href=&quot;x&quot;&gt;l&#39;été &amp; co&lt;/a&gt;");
  assert.equal(esc(null), "");
  assert.equal(esc(undefined), "");
  assert.equal(esc(0), "0");
  const cleDe = js("cleDe");
  assert.equal(cleDe("00008101-000a1b2c3d4e5f60"), "00008101000A1B2C3D4E5F60", "comme cle_de de scx-ferme");
  assert.equal(cleDe(undefined), "");
});

test("modèles, durées, délai de verrouillage", async () => {
  const { js } = await charger();
  const modele = js("modele");
  assert.equal(modele("iPhone13,1"), "iPhone 12 mini");
  assert.equal(modele("iPhone15,2"), "iPhone 14 Pro");
  assert.equal(modele("iPhone99,9"), "iPhone99,9", "inconnu : l'identifiant");
  assert.equal(modele(undefined), "");
  const duree = js("duree");
  for (const [s, attendu] of [[0, "0 s"], [-5, "0 s"], [59.4, "59 s"], [59.6, "1 min"], [60, "1 min"], [3599, "59 min"], [3600, "1 h 00"], [3725, "1 h 02"], [90000, "25 h 00"]]) {
    assert.equal(duree(s), attendu, String(s));
  }
  const dureeRepos = js("dureeRepos");
  for (const [s, attendu] of [[0, "Jamais"], ["0", "Jamais"], [30, "30 s"], [60, "1 min"], [90, "2 min"], [1800, "30 min"]]) {
    assert.equal(dureeRepos(s), attendu, String(s));
  }
});

test("flotte lue par la commande Tauri « flotte » : iPhones de chaque machine joignable", async () => {
  const injoignable = { machine: "serveur1", hote: "utilisateur@exemple", ok: false, erreur: "La ferme ne répond pas" };
  const { js, tauri } = await charger({ flotte: flotte(undefined, [injoignable]) });
  assert.ok(tauri.appels.some(([c]) => c === "flotte"));
  assert.equal(js("etat.lu"), true);
  const tels = js("telephones()");
  assert.deepEqual(Array.from(tels, (t) => `${t.machine}/${t.nom}`), ["Ce Mac/iphone-01", "Ce Mac/iphone-02", "Ce Mac/iphone-03"]);
  assert.equal(js("telephones('serveur1').length"), 0, "machine injoignable : aucun iPhone");
  assert.equal(js("trouverTel('Ce Mac', 'iphone-02').etape"), 2);
  assert.equal(js("trouverTel('Ce Mac', 'inconnu')"), undefined);
});

test("tonalité, libellé et détails d'un iPhone", async () => {
  const { js } = await charger();
  const [pret, demarrage, panne] = js("telephones()");
  const ton = js("ton"), libelle = js("libelle"), details = js("details");
  assert.deepEqual([ton(pret), ton(demarrage), ton(panne)], ["ok", "info", "bad"]);
  for (const [e, attendu] of [["attend Apple", "warn"], ["recherche", "warn"], ["en file", "info"], ["clignote", "bad"], ["fermé", "neutre"], ["débranché", "neutre"]]) {
    assert.equal(ton({ ...pret, etat: e }), attendu, e);
  }
  js("etat.vue = 'tel'; etat.machine = 'Ce Mac'; etat.tel = 'iphone-03'");
  assert.equal(ton(panne), "info", "l'iPhone ouvert dans la fiche : bleu");
  js("etat.vue = 'flotte'; etat.machine = null; etat.tel = null");
  assert.equal(details(pret), "Prêt · 87 % · 31°");
  assert.equal(details(demarrage), "Démarrage");
  assert.equal(details(panne), "En panne · 54 %");
  assert.equal(libelle({ ...pret, regardee: true }), "En direct");
  assert.equal(details({ ...pret, etat: "débranché" }), "Liaison USB perdue · 31°", "batterie d'un iPhone débranché : pas affichée");
  assert.equal(libelle({ etat: undefined }), "");
});

test("arrivées : adoption, attente d'Apple, installation", async () => {
  const ferme = donnee("api-ferme.json");
  ferme.arrivees["00008101000B1B2C3D4E5F61"] = { udid: "00008101-000B1B2C3D4E5F61", fini: null, etapes: [{ titre: "détecté", heure: "2026-12-10 08:00:00" }] };
  ferme.arrivees["00008101000A1B2C3D4E5F60"] = { udid: "00008101-000A1B2C3D4E5F60", fini: "2026-12-01 10:00:00", etapes: [] };
  const { js } = await charger({ flotte: flotte(ferme) });
  const a = js("arrivees()");
  assert.equal(a.length, 3, "arrivée finie : plus listée");
  const [adoption, apple, installation] = a;
  assert.equal(adoption.cle, "00008110000D1B2C3D4E5F63");
  assert.equal(adoption.nom, "iPhone 4E5F63");
  assert.equal(adoption.tel, null, "pas encore dans la ferme");
  assert.equal(apple.nom, "iphone-03");
  assert.equal(apple.modele, "iPhone15,2");
  assert.equal(apple.histoire.etapes[1].titre, "inscrit chez Apple", "historique gardé par la ferme");
  assert.equal(installation.installation, true);
  assert.equal(installation.nom, "iphone-02");

  const etapeArrivee = js("etapeArrivee"), demandeGeste = js("demandeGeste");
  assert.equal(etapeArrivee(adoption), 1);
  assert.equal(demandeGeste(adoption), true, "« Se fier » : la personne doit agir");
  assert.equal(etapeArrivee(apple), 4);
  assert.equal(etapeArrivee({ apple: { etape: "signature" } }), 5);
  assert.equal(etapeArrivee(installation), 6);
  for (const [texte, etape, geste] of [["« Se fier » touché", 3, false], ["attend le mode développeur", 2, true], ["mode développeur activé", 3, false], ["préparation", 3, false]]) {
    assert.equal(etapeArrivee({ adoption: { texte } }), etape, texte);
    assert.equal(demandeGeste({ adoption: { texte } }), geste, texte);
  }
});

test("préférences : défaut, puis choix gardé", async () => {
  const { js } = await charger({ stock: { "pref:masquerAttente": "oui", "pref:animations": "non" } });
  assert.equal(js("pref('masquerAttente')"), true);
  assert.equal(js("pref('animations')"), false);
  assert.equal(js("pref('grouperMachines')"), true, "défaut");
  assert.equal(js("pref('sansNotifInfo')"), false, "défaut");
});

test("onglet Image : réglages du flux lus dans « reglages_video » de la ferme", async () => {
  const { js } = await charger();
  const h = js("ongletImage()");
  assert.match(h, /name="ips"[^>]*value="60"/);
  assert.match(h, /name="ips_cache"[^>]*value="2"/);
  assert.match(h, /name="echelle"[^>]*value=""/, "absent : champ vide (valeur par défaut en gris)");
  assert.match(h, /class="interrupteur on" data-h264/, "H.264 coché");
  assert.match(h, /data-deroulant="defaut"[^]*WDA/);
});

test("pages de la flotte : noms, messages et machines venus des iPhones toujours échappés", async () => {
  const piege = `<img src=x onerror="alert(1)">`;
  const ferme = donnee("api-ferme.json");
  for (const t of ferme.telephones) { t.nom = piege + t.nom; t.message = piege; t.mesures.modele = piege; }
  const nouveau = Object.values(ferme.nouveaux)[0];
  nouveau.nom = piege; nouveau.texte = piege;
  const apple = Object.values(ferme.attente_apple)[0];
  apple.nom = piege; apple.texte = piege;
  const { js } = await charger({ flotte: [{ machine: piege, hote: "", ok: true, ferme }] });
  js("etat.lu = true");
  for (const [nom, code] of [["flotte", "pageFlotte()"], ["flotte par machine", "etat.machine = etat.flotte[0].machine; pageFlotte()"], ["suivi", "pageTraiter()"], ["paramètres", "etat.onglet = 'general'; pageParametres()"], ["image", "ongletImage()"]]) {
    const h = js(code);
    assert.ok(h.length > 100, nom);
    assert.ok(!h.includes("<img src=x"), `${nom} : balise injectée`);
  }
  for (const t of js("telephones()")) {
    const h = js("carteTel")(t);
    assert.ok(h.includes("&lt;img src=x onerror=&quot;alert(1)&quot;&gt;"), "nom affiché échappé");
    assert.ok(!h.includes("<img src=x"));
  }
});

test("recherche sur téléphone : sans accents ni casse, tous les mots, serveur, modèle, état et identifiant", async () => {
  const { js } = await charger();
  const t = { nom: "Exemple", machine: "serveur2", etat: "débranché", udid: "00008101-0010ABCD42E2001E", mesures: { modele: "iPhone13,1", ios: "27.2.1" } };
  const trouve = (q) => js("(t, q) => correspond(t, simple(q).split(/\\s+/).filter(Boolean))")(t, q);
  for (const q of ["exemple", "MATH", "math serveur2", "serveur2 math", "12 mini", "debranche", "ios 27", "0010abcd", "00008101-0010"]) assert.ok(trouve(q), q);
  for (const q of ["exemple", "math exemple", "serveur3", "iphone 15", "01e"]) assert.ok(!trouve(q), q);
});

test("setup : avancement en direct, étape « à toi », lancement envoyé à la ferme", async () => {
  const ferme = donnee("api-ferme.json"), tel = ferme.telephones[0];
  const etape = { cle: "app.a", nom: "Exemple", etat: "a_toi", detail: "Tape le mot de passe", debut: 1766699990, fin: 0, image: false };
  const resume = { udid: tel.udid, nom: tel.nom, etat: "a_toi", message: "", total: 2, faits: 1, echecs: 0, etape: etape.nom, detail: etape.detail, etape_debut: etape.debut };
  ferme.setup = { ...ferme.setup, en_cours: true, debut: 1766699000, tels: [resume] };
  const lu = { ...ferme.setup, tels: [{ ...resume, etapes: [{ ...etape, cle: "reglage.batterie", nom: "Batterie", etat: "fait", detail: "" }, etape] }], faits: {},
    modele: { reglages: ["batterie"], apps: [{ nom: "Exemple", id: 1, bundle: "a" }], wifi: "", ecran: null, au_choix: [] },
    catalogue: [{ cle: "batterie", groupe: "Affichage", note: "", nom: "Batterie" }] };
  const { js, tauri } = await charger({ flotte: flotte(ferme), reponses: { setup: (a) => (a.action === "lire" ? lu : { ok: true }) } });
  await js("lireSetup()");
  let h = js("pageSetup()");
  assert.match(h, /50 %/);
  assert.match(h, /Tape le mot de passe[\s\S]*Ouvrir l'iPhone/);
  assert.match(h, /data-setup="lancer" disabled/, "déjà en cours : pas de deuxième lancement");
  assert.ok(!h.includes("etapes-setup"), "étapes repliées");
  js(`SU.ouverts.add(${JSON.stringify(tel.udid)})`);
  assert.match(js("pageSetup()"), /etapes-setup/);
  await js(`agirSetup("arreter")`);
  assert.deepEqual(structuredClone(tauri.appels.filter(([c]) => c === "setup").at(-1)[1]), { machine: "Ce Mac", action: "arreter", corps: {} });
  delete ferme.setup; // ferme pas encore à jour
  js(`etat.flotte = ${JSON.stringify(flotte(ferme))}`);
  assert.match(js("pageSetup()"), /pas à jour/);
});
