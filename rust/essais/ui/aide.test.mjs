// Aide à distance : le service de passage (diagnostic/serveur.js) sur une base SQLite en mémoire, l'outil du développeur
// (diagnostic/diag.mjs), et la question posée par l'app.
import { test } from "node:test";
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import zlib from "node:zlib";
import { DatabaseSync } from "node:sqlite";
import serveur from "../../diagnostic/serveur.js";
import { dechiffrer, signerOrdre } from "../../diagnostic/diag.mjs";
import { app, fauxTauri, donnee } from "./banc.mjs";

const pem = (k) => k.export({ type: "pkcs8", format: "pem" }), brut = (k) => k.export({ type: "spki", format: "der" }).subarray(-32);
const chiffre = crypto.generateKeyPairSync("x25519"), ordres = crypto.generateKeyPairSync("ed25519");
const sha = (t) => crypto.createHash("sha256").update(t).digest("hex");

/// Juste ce que le service demande à D1
function base() {
  const db = new DatabaseSync(":memory:");
  db.exec(fs.readFileSync(new URL("../../diagnostic/base.sql", import.meta.url), "utf8"));
  const demande = (sql, args = []) => ({
    bind: (...a) => demande(sql, a.map((x) => (x instanceof ArrayBuffer ? new Uint8Array(x) : x))),
    all: async () => ({ results: db.prepare(sql).all(...args) }),
    run: async () => db.prepare(sql).run(...args),
  });
  return { prepare: demande, batch: (l) => Promise.all(l.map((d) => d.all())) };
}
const env = () => ({ DB: base(), CLE_ORDRES: brut(ordres.publicKey).toString("base64") });
const client = () => { const jeton = crypto.randomBytes(24).toString("hex"); return { jeton, id: sha(jeton).slice(0, 16) }; };
const appeler = async (e, methode, route, entetes, body) => {
  const r = await serveur.fetch(new Request(`https://x${route}`, { method: methode, headers: entetes, body }), e);
  return [r.status, await r.json()];
};
const app_ = (e, c, methode, route, body) => appeler(e, methode, `/v1/${route}`, { "X-Id": c.id, "X-Jeton": c.jeton }, body);
const op = (e, methode, route, body = "", cle = ordres.privateKey, decalage = 0) => {
  const t = Math.floor(Date.now() / 1000) + decalage;
  const s = crypto.sign(null, Buffer.from(`ios-scrcpy lecture\n${methode}\n/v1/op/${route}\n${t}\n${sha(body)}`), cle).toString("base64");
  return appeler(e, methode, `/v1/op/${route}`, { "X-Signature": `${t}.${s}` }, body || undefined);
};
/// Même chiffrement que crates/scx-app/src/aide.rs
function chiffrer(objet, id) {
  const eph = crypto.generateKeyPairSync("x25519"), pub = brut(eph.publicKey);
  const commun = crypto.diffieHellman({ privateKey: eph.privateKey, publicKey: chiffre.publicKey });
  const k = Buffer.from(crypto.hkdfSync("sha256", commun, Buffer.concat([pub, brut(chiffre.publicKey)]), "ios-scrcpy diagnostic 1", 32));
  const c = crypto.createCipheriv("aes-256-gcm", k, Buffer.alloc(12)); c.setAAD(Buffer.from(id));
  return Buffer.concat([Buffer.from([1]), pub, c.update(zlib.gzipSync(JSON.stringify(objet))), c.final(), c.getAuthTag()]);
}

test("aide : un envoi arrive chiffré, seul le développeur le liste et le lit", async () => {
  const e = env(), a = client();
  assert.deepEqual(await app_(e, a, "POST", "envoi", chiffrer({ texte: "bonjour" }, a.id)), [200, { direct: false, ordres: [] }]);
  const [, liste] = await op(e, "GET", "clients");
  assert.equal(liste.length, 1); assert.equal(liste[0].id, a.id);
  const [, envois] = await op(e, "GET", `envois?id=${a.id}&apres=0`);
  assert.deepEqual(dechiffrer(Buffer.from(envois[0].corps, "base64"), a.id, pem(chiffre.privateKey)), { texte: "bonjour" });
  assert.throws(() => dechiffrer(Buffer.from(envois[0].corps, "base64"), "autre", pem(chiffre.privateKey)));
  // autre clé, demande trop vieille, sans signature
  assert.equal((await op(e, "GET", "clients", "", crypto.generateKeyPairSync("ed25519").privateKey))[0], 403);
  assert.equal((await op(e, "GET", "clients", "", ordres.privateKey, -300))[0], 403);
  assert.equal((await appeler(e, "GET", "/v1/op/clients", {}))[0], 403);
});

test("aide : on n'écrit, ne lit et n'efface que sous son propre numéro", async () => {
  const e = env(), a = client(), b = client();
  await app_(e, a, "POST", "envoi", Buffer.from("x"));
  assert.equal((await app_(e, { id: a.id, jeton: b.jeton }, "DELETE", "moi"))[0], 403);
  assert.equal((await app_(e, { id: a.id, jeton: "" }, "POST", "envoi", Buffer.from("x")))[0], 403);
  assert.equal((await app_(e, a, "POST", "envoi", Buffer.alloc(1_100_000)))[0], 413);
  await app_(e, b, "DELETE", "moi");
  assert.equal((await op(e, "GET", "clients"))[1].length, 1, "celui d'à côté reste");
  await app_(e, a, "DELETE", "moi");
  assert.equal((await op(e, "GET", "clients"))[1].length, 0);
  assert.deepEqual((await op(e, "GET", `envois?id=${a.id}&apres=0`))[1], []);
});

test("aide : les ordres vont à leur destinataire, jusqu'à leur fin", async () => {
  const e = env(), a = client(), b = client(), t = Math.floor(Date.now() / 1000);
  for (const c of [a, b]) await app_(e, c, "POST", "envoi", Buffer.from("x"));
  const ordre = signerOrdre({ id: a.id, n: 1, op: "etat", params: {}, expire: t + 60 }, pem(ordres.privateKey));
  assert.equal((await op(e, "POST", "ordre", JSON.stringify(ordre)))[0], 200);
  await op(e, "POST", "ordre", JSON.stringify(signerOrdre({ id: a.id, n: 2, op: "etat", expire: t - 1 }, pem(ordres.privateKey))));
  await op(e, "POST", `direct?id=${a.id}&secondes=60`);
  assert.deepEqual(await app_(e, a, "GET", "attente"), [200, { direct: true, ordres: [ordre] }]);
  assert.deepEqual(await app_(e, b, "GET", "attente"), [200, { direct: false, ordres: [] }]);
});

test("aide : ce qui a plus de 14 jours est effacé", async () => {
  const e = env(), a = client();
  await app_(e, a, "POST", "envoi", Buffer.from("vieux")); await app_(e, a, "POST", "envoi", Buffer.from("neuf"));
  await e.DB.prepare("UPDATE envois SET recu = recu - 15 * 86400 WHERE n = 1").run();
  await serveur.scheduled(null, e);
  const [, envois] = await op(e, "GET", `envois?id=${a.id}&apres=0`);
  assert.deepEqual(envois.map((x) => Buffer.from(x.corps, "base64").toString()), ["neuf"]);
  assert.equal((await op(e, "GET", "clients"))[1][0].octets, 4);
});

test("aide : la question n'est posée que sans réponse, et les réglages disent où on en est", async () => {
  const charger = async (choix) => {
    const etat = { choix, numero: "AB12CD34", depuis: 1, dernier_envoi: 0, erreur: "", demandes: [{ heure: 5, op: "etat", tel: null }] };
    const tauri = fauxTauri({ trace_ui: null, journal_app: null, flotte: [{ machine: "Ce Mac", hote: "", ok: true, ferme: donnee("api-ferme.json") }], diagnostic_etat: etat, diagnostic_choisir: ({ oui }) => ({ ...etat, choix: oui ? "oui" : "non" }) });
    const ctx = await app({ tauri });
    ctx.executer("globalThis.posee = 0; demanderDiag = () => { posee++; }");
    await ctx.executer("lireDiag().then(() => { if (etat.diag && !etat.diag.choix) demanderDiag(); })");
    return { js: (c) => ctx.executer(c), tauri };
  };
  for (const [choix, posee] of [["", 1], ["oui", 0], ["non", 0]]) {
    const { js } = await charger(choix);
    assert.equal(js("posee"), posee, `choix « ${choix} »`);
    assert.equal(js("panneauDiag()").includes("AB12CD34"), choix === "oui");
    assert.equal(js("panneauDiag()").includes(`data-diag-choix="${choix === "oui" ? "non" : "oui"}"`), true);
  }
  const { js, tauri } = await charger("");
  await js("choisirDiag(false)");
  assert.deepEqual(tauri.appels.filter(([c]) => c === "diagnostic_choisir").map(([, a]) => ({ ...a })), [{ oui: false }]);
});

test("journal de l'app : l'échec d'une commande y est, sans ses arguments", async () => {
  const tauri = fauxTauri({ trace_ui: null, journal_app: null, flotte: [] });
  const ctx = await app({ tauri });
  await ctx.executer(`invoke("definir_code", { machine: "Ce Mac", fichier: "f", code: "987654" }).catch(() => {})`);
  await new Promise((r) => setTimeout(r, 5));
  const lignes = tauri.appels.filter(([c]) => c === "journal_app").map(([, a]) => a.texte);
  assert.ok(lignes.some((l) => l.startsWith("commande definir_code Ce Mac : échec")), lignes.join("\n"));
  assert.ok(!lignes.some((l) => l.includes("987654")));
});

test("version : le bouton dit ce qu'il en est, même quand GitHub ne répond pas", async () => {
  const etats = [[{ disponible: true, version: "9.9.9", actuelle: "1.0.0" }, "data-maj>", "La 9.9.9 est sortie."], [{ disponible: false }, "data-chercher-maj", "C'est la dernière version."]];
  for (const [maj, bouton, texte] of etats) {
    const ctx = await app({ tauri: fauxTauri({ trace_ui: null, journal_app: null, flotte: [], verifier_maj: maj, version_app: { empreinte: "x", commit: "y" } }) });
    await ctx.executer("verifierMaj(true)"); await new Promise((r) => setTimeout(r, 5));
    const h = ctx.executer("prefVersion()");
    assert.ok(h.includes("ios-scrcpy 0.0.0-essai"), h);
    assert.ok(h.includes(bouton) && h.includes(texte), h);
  }
  const ctx = await app({ tauri: fauxTauri({ trace_ui: null, journal_app: null, flotte: [], verifier_maj: () => { throw "GitHub injoignable"; } }) });
  await ctx.executer("verifierMaj(true)");
  assert.ok(ctx.executer("prefVersion()").includes("GitHub injoignable"));
});
