// Traduction de l'interface à la volée (ui/langue.js) : dictionnaire, {n} réordonnés, textes composés, pluriels,
// et parcours d'un petit DOM factice (textes, infobulles, zones à ne pas toucher, ajouts observés).
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { page, lireUi, stockage, UI } from "./banc.mjs";

/// Charge langue.js avec un dictionnaire donné (ou le vrai, langue-en.js) ; rend window.tr et le contexte.
function langue({ choix = "en", navigateur = "fr-FR", dico = null, document = null } = {}) {
  const observateurs = [];
  const ctx = page({
    localStorage: stockage(choix ? { "pref:langue": choix } : {}),
    navigator: { language: navigateur },
    document: document || { documentElement: {}, body: null, title: "", addEventListener() {} },
    MutationObserver: class { constructor(f) { observateurs.push(f); } observe() {} },
  });
  if (dico) ctx.TRADUCTION_EN = dico;
  else ctx.executer(lireUi("langue-en.js"), "langue-en.js");
  ctx.executer(lireUi("langue.js"), "langue.js");
  return { tr: ctx.tr, ctx, observateurs };
}

test("choix de la langue : réglage, sinon celle du système", () => {
  for (const [choix, navigateur, attendu] of [["fr", "en-US", "fr"], ["en", "fr-FR", "en"], ["auto", "fr-CA", "fr"], ["auto", "en-GB", "en"], [null, "fr", "fr"], [null, "", "en"], ["auto", "frisian", "en"]]) {
    const { ctx } = langue({ choix, navigateur, dico: {} });
    assert.equal(ctx.LANGUE, attendu, `${choix} / ${navigateur}`);
    assert.equal(ctx.document.documentElement.lang, attendu);
  }
});

test("en français, rien ne change", () => {
  const { tr } = langue({ choix: "fr", dico: { "Prêt": "Ready" } });
  assert.equal(tr("Prêt"), "Prêt");
  assert.equal(tr(12), 12, "valeur non texte rendue telle quelle");
});

test("texte exact, espaces autour gardés, espaces intérieurs normalisés", () => {
  const { tr } = langue({ dico: { "Ajouter un serveur": "Add a server" } });
  assert.equal(tr("Ajouter un serveur"), "Add a server");
  assert.equal(tr("  Ajouter un serveur\n"), "  Add a server\n");
  assert.equal(tr("Ajouter  un\n  serveur"), "Add a server");
  assert.equal(tr("Ajouter un autre serveur"), "Ajouter un autre serveur", "inconnu : inchangé");
  assert.equal(tr("12 %"), "12 %", "sans lettre : inchangé");
  assert.equal(tr(""), "");
});

test("{n} : valeurs reprises, réordonnées, et traduites si elles sont au dictionnaire", () => {
  const { tr } = langue({ dico: { "{0} sur {1}": "{1}: {0}", "Prêt": "Ready", "État : {0}": "State: {0}", "Test de {1}": "Test of {1}" } });
  assert.equal(tr("3 sur 5"), "5: 3");
  assert.equal(tr("État : Prêt"), "State: Ready");
  assert.equal(tr("État : en rodage"), "State: en rodage");
  assert.equal(tr("Test de iphone-01"), "Test of iphone-01", "numéros qui ne commencent pas à 0");
});

test("{n} : le motif le plus long passe d'abord ; pluriels français sans objet en anglais", () => {
  const { tr } = langue({ dico: { "{0} prêt{1}": "{0} ready", "{0} prêt{1}, {2} en panne": "{0} ready, {2} failed{1}" } });
  assert.equal(tr("2 prêts, 1 en panne"), "2 ready, 1 failed");
  assert.equal(tr("1 prêt, 3 en panne"), "1 ready, 3 failed");
  assert.equal(tr("4 prêts"), "4 ready");
});

test("{n} : caractères spéciaux des expressions régulières pris à la lettre", () => {
  const { tr } = langue({ dico: { "Coût (en €) ? [bêta] {0}+ ^$|.*": "Cost (€)? [beta] {0}+ ^$|.*", "Prix {0}": "Price $& $1 {0}" } });
  assert.equal(tr("Coût (en €) ? [bêta] 5+ ^$|.*"), "Cost (€)? [beta] 5+ ^$|.*");
  assert.equal(tr("Coût (en €) X [bêta] 5+ ^$|.*"), "Coût (en €) X [bêta] 5+ ^$|.*", "« ? » n'est pas un joker");
  assert.equal(tr("Prix 3 €"), "Price $& $1 3 €", "$ de la traduction gardé tel quel");
});

test("texte composé « A · B » : chaque morceau traduit à part", () => {
  const { tr } = langue({ dico: { "Prêt": "Ready", "Démarrage": "Starting", "En direct": "Live" } });
  assert.equal(tr("Prêt · 87 % · 31°"), "Ready · 87 % · 31°");
  assert.equal(tr("iPhone01 · Démarrage"), "iPhone01 · Starting");
  assert.equal(tr("iPhone01 · serveur1"), "iPhone01 · serveur1", "aucun morceau connu : inchangé");
});

test("vrai dictionnaire : cohérent avec i18n/en.json, motifs valables, {n} de l'anglais présents en français", () => {
  const { ctx } = langue({ choix: "fr" });
  const dico = ctx.TRADUCTION_EN;
  const en = JSON.parse(fs.readFileSync(path.join(UI, "../i18n/en.json"), "utf8"));
  assert.deepEqual({ ...dico }, en, "langue-en.js à refaire : python3 i18n/extraire.py --ecrire");
  assert.ok(Object.keys(dico).length > 500);
  for (const [fr, anglais] of Object.entries(dico)) {
    assert.ok(anglais.trim(), `traduction vide : ${fr}`);
    const deFr = new Set(fr.match(/\{\d+\}/g) || []);
    for (const n of anglais.match(/\{\d+\}/g) || []) assert.ok(deFr.has(n), `${n} absent du texte français : ${fr}`);
  }
});

test("vrai dictionnaire : textes de l'app et de la ferme", () => {
  const { tr } = langue();
  assert.equal(tr("Arrêter la ferme ?"), "Stop the farm?");
  assert.equal(tr("Réglages enregistrés : 2 sessions relancées"), "Settings saved: 2 sessions restarted");
  assert.equal(tr("Réglages enregistrés : 1 session relancée"), "Settings saved: 1 session restarted");
  assert.equal(tr("Il reste 3 étapes"), "3 steps left");
  assert.equal(tr("2 prêts, 1 en panne"), "2 ready, 1 failed");
  // message écrit par la ferme (signature.rs), affiché tel quel par l'app
  assert.equal(tr("Apple traite l'iPhone (12 min ; ça peut prendre jusqu'à 72 h, rien à faire)"),
    "Apple is processing the iPhone (12 min; it can take up to 72 h, nothing to do)");
});

// ---------------------------------------------------------------------------------------------------------
// DOM factice

class Element {
  constructor(balise, attributs = {}, enfants = []) {
    this.nodeType = 1;
    this.tagName = balise.toUpperCase();
    this.attributs = { ...attributs };
    this.childNodes = [];
    this.parentElement = null;
    if (attributs.type) this.type = attributs.type;
    if (attributs.value) this.value = attributs.value;
    for (const e of enfants) this.ajouter(typeof e === "string" ? texte(e) : e);
  }
  ajouter(n) { n.parentElement = this; this.childNodes.push(n); return n; }
  getAttribute(k) { return k in this.attributs ? this.attributs[k] : null; }
  setAttribute(k, v) { this.attributs[k] = String(v); }
  correspond(selecteur) {
    return selecteur.split(",").map((s) => s.trim()).some((s) =>
      s.startsWith(".") ? (this.attributs.class || "").split(/\s+/).includes(s.slice(1))
        : s.startsWith("[") ? s.slice(1, -1) in this.attributs : this.tagName === s.toUpperCase());
  }
  closest(selecteur) {
    for (let e = this; e; e = e.parentElement) if (e.correspond(selecteur)) return e;
    return null;
  }
  get texte() { return this.childNodes.map((n) => (n.nodeType === 3 ? n.nodeValue : n.texte)).join(""); }
}
const texte = (s) => ({ nodeType: 3, nodeValue: s, parentElement: null });
const el = (b, a, e) => new Element(b, a, e);

function documentFactice(body) {
  return {
    documentElement: {}, body, title: "Arrêter la ferme", addEventListener() {},
    createTreeWalker(racine) {
      const tous = [];
      const parcourir = (n) => { for (const c of n.childNodes || []) { tous.push(c); parcourir(c); } };
      parcourir(racine);
      let i = 0;
      return { nextNode: () => tous[i++] || null };
    },
  };
}

function pageFactice() {
  const n = {
    infobulle: el("div", { title: "Ajouter un serveur" }, ["Ajouter un serveur"]),
    code: el("code", {}, ["Ajouter un serveur"]),
    selection: el("div", { class: "carte selectionnable" }, [el("span", {}, ["Ajouter un serveur"])]),
    brut: el("button", { "data-brut": "" }, ["Arrêter la ferme"]),
    zone: el("textarea", {}, ["Mot de passe"]),
    espaces: el("p", {}, ["  Arrêter la ferme  "]),
    aria: el("button", { "aria-label": "Afficher le mot de passe", "data-tip": "Ajouter un serveur" }, []),
  };
  const body = el("body", {}, Object.values(n));
  return { body, n };
}

test("DOM : textes et infobulles traduits au chargement, zones brutes laissées", () => {
  const { body, n } = pageFactice();
  const { ctx } = langue({ document: documentFactice(body) });
  assert.equal(n.infobulle.texte, "Add a server");
  assert.equal(n.infobulle.getAttribute("title"), "Add a server");
  assert.equal(n.aria.getAttribute("aria-label"), "Show password");
  assert.equal(n.aria.getAttribute("data-tip"), "Add a server");
  assert.equal(n.espaces.texte, "  Stop the farm  ");
  assert.equal(n.code.texte, "Ajouter un serveur", "code : jamais traduit");
  assert.equal(n.selection.texte, "Ajouter un serveur", ".selectionnable : jamais traduit");
  assert.equal(n.brut.texte, "Arrêter la ferme", "[data-brut] : jamais traduit");
  assert.equal(n.zone.texte, "Mot de passe", "contenu d'un champ : jamais traduit");
  assert.equal(ctx.document.title, "Stop the farm");
});

test("DOM : ajouts, textes et infobulles modifiés ensuite (MutationObserver)", () => {
  const { body } = pageFactice();
  const { observateurs } = langue({ document: documentFactice(body) });
  assert.equal(observateurs.length, 1);
  const observer = observateurs[0];
  const ajout = el("div", { title: "Arrêter la ferme" }, ["Ajouter un serveur", el("code", {}, ["Arrêter la ferme"])]);
  body.ajouter(ajout);
  observer([{ type: "childList", addedNodes: [ajout] }]);
  assert.equal(ajout.getAttribute("title"), "Stop the farm");
  assert.equal(ajout.childNodes[0].nodeValue, "Add a server");
  assert.equal(ajout.childNodes[1].texte, "Arrêter la ferme");
  const t = ajout.childNodes[0];
  t.nodeValue = "Arrêter la ferme";
  observer([{ type: "characterData", target: t }]);
  assert.equal(t.nodeValue, "Stop the farm");
  ajout.setAttribute("title", "Ajouter un serveur");
  observer([{ type: "attributes", target: ajout, attributeName: "title" }]);
  assert.equal(ajout.getAttribute("title"), "Add a server");
  const seul = texte("Ajouter un serveur");
  body.ajouter(seul);
  observer([{ type: "childList", addedNodes: [seul] }]);
  assert.equal(seul.nodeValue, "Add a server");
});

test("correction : textes d'aide, infobulles et boutons des champs traduits (pas ce qui y est tapé)", () => {
  const champ = el("input", { type: "password", placeholder: "Mot de passe", title: "Afficher le mot de passe", value: "Mot de passe" });
  const bouton = el("input", { type: "submit", value: "Arrêter la ferme" });
  const zone = el("textarea", { placeholder: "Code des iPhones" }, ["Mot de passe"]);
  const body = el("body", {}, [el("form", {}, [champ, bouton, zone])]);
  const { observateurs } = langue({ document: documentFactice(body) });
  assert.equal(champ.getAttribute("placeholder"), "Password");
  assert.equal(champ.getAttribute("title"), "Show password");
  assert.equal(champ.value, "Mot de passe", "ce qui est tapé dans un champ n'est jamais traduit");
  assert.equal(bouton.value, "Stop the farm");
  assert.equal(zone.getAttribute("placeholder"), "iPhone passcode");
  assert.equal(zone.texte, "Mot de passe");
  const nouveau = el("input", { placeholder: "Texte tapé dans le champ actif de l'iPhone" });
  body.ajouter(nouveau);
  observateurs[0]([{ type: "childList", addedNodes: [nouveau] }]);
  assert.equal(nouveau.getAttribute("placeholder"), "Text typed into the iPhone's focused field");
});
