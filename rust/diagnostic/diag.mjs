#!/usr/bin/env node
// Outil du développeur pour l'aide à distance (voir README.md).
//   diag.mjs cles                       crée les clés (une fois) et écrit chiffre.pub et ordres.pub
//   diag.mjs liste                      les installations qui ont accepté
//   diag.mjs lire NUMERO [--tout]       télécharge et déchiffre ce qui est nouveau (ou tout), range dans ~/.config/scx-diagnostic/NUMERO/
//   diag.mjs suivre NUMERO [minutes]    en direct (envois toutes les 4 s)
//   diag.mjs demander NUMERO OP [cle=valeur…]   etat, interface, iphones, version, video tel= mode=, relancer_session tel=
//   diag.mjs effacer NUMERO
// NUMERO : le début suffit (celui que montre l'app).
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";
import { fileURLToPath } from "node:url";

const SERVEUR = process.env.SCX_DIAG_SERVEUR || "https://diag.nunosint.fr";
const DOSSIER = process.env.SCX_DIAG_DOSSIER || path.join(os.homedir(), ".config/scx-diagnostic");
const ICI = path.dirname(fileURLToPath(import.meta.url));
const FICHIER = path.join(DOSSIER, "cles.json");
const brut = (cle) => cle.export({ type: "spki", format: "der" }).subarray(-32);
const lireCles = () => JSON.parse(fs.readFileSync(FICHIER, "utf8"));
const privee = (pem) => crypto.createPrivateKey(pem);

export function dechiffrer(corps, id, pem) {
  if (corps[0] !== 1) throw new Error("format inconnu");
  const eph = corps.subarray(1, 33), cle = privee(pem);
  const commun = crypto.diffieHellman({ privateKey: cle, publicKey: crypto.createPublicKey({ key: Buffer.concat([Buffer.from("302a300506032b656e032100", "hex"), eph]), format: "der", type: "spki" }) });
  const k = Buffer.from(crypto.hkdfSync("sha256", commun, Buffer.concat([eph, brut(crypto.createPublicKey(cle))]), "ios-scrcpy diagnostic 1", 32));
  const d = crypto.createDecipheriv("aes-256-gcm", k, Buffer.alloc(12));
  d.setAAD(Buffer.from(id)); d.setAuthTag(corps.subarray(-16));
  return JSON.parse(zlib.gunzipSync(Buffer.concat([d.update(corps.subarray(33, -16)), d.final()])));
}
export const signerOrdre = (ordre, pem) => {
  const charge = JSON.stringify(ordre);
  return { charge, signature: crypto.sign(null, Buffer.from(`ios-scrcpy ordre\n${charge}`), privee(pem)).toString("base64") };
};
export async function api(methode, route, corps = "", pem = lireCles().ordres, serveur = SERVEUR) {
  const t = Math.floor(Date.now() / 1000), sha = crypto.createHash("sha256").update(corps).digest("hex");
  const signature = crypto.sign(null, Buffer.from(`ios-scrcpy lecture\n${methode}\n/v1/op/${route}\n${t}\n${sha}`), privee(pem)).toString("base64");
  const r = await fetch(`${serveur}/v1/op/${route}`, { method: methode, body: corps || undefined, headers: { "X-Signature": `${t}.${signature}` }, signal: AbortSignal.timeout(20000) });
  if (!r.ok) throw new Error(`HTTP ${r.status} ${await r.text()}`);
  return r.json();
}

const heure = (s) => new Date(s * 1000).toLocaleString("fr-FR");
async function trouver(debut) {
  const c = (await api("GET", "clients")).filter((x) => x.id.startsWith(String(debut || "").toLowerCase()));
  if (!debut || c.length !== 1) throw new Error(c.length ? "numéro ambigu" : "installation inconnue");
  return c[0].id;
}
async function lire(id, tout) {
  const d = path.join(DOSSIER, id), marque = path.join(d, ".lu");
  fs.mkdirSync(d, { recursive: true, mode: 0o700 });
  let apres = !tout && fs.existsSync(marque) ? Number(fs.readFileSync(marque, "utf8")) : 0;
  if (tout) for (const f of fs.readdirSync(d)) if (/\.(log|jsonl)$/.test(f)) fs.rmSync(path.join(d, f));
  for (;;) {
    const envois = await api("GET", `envois?id=${id}&apres=${apres}`);
    for (const e of envois) {
      apres = e.n;
      let m;
      try { m = dechiffrer(Buffer.from(e.corps, "base64"), id, lireCles().chiffre); } catch (err) { console.log(`envoi ${e.n} illisible : ${err.message}`); continue; }
      const { blocs = [], ...reste } = m;
      if (reste.bonjour || reste.resultats) { console.log(`— ${heure(e.recu)} · ${m.version} · ${m.systeme}\n${JSON.stringify(reste.bonjour || reste.resultats, null, 1)}`); fs.appendFileSync(path.join(d, "reponses.jsonl"), JSON.stringify(reste) + "\n", { mode: 0o600 }); }
      for (const b of blocs) {
        // le nom vient de l'autre ordinateur : jamais un chemin
        const nom = String(b.journal).replace(/[^\p{L}\p{N}_-]+/gu, "_").slice(0, 80);
        fs.appendFileSync(path.join(d, `${nom}.log`), b.texte, { mode: 0o600 });
        // eslint-disable-next-line no-control-regex
        for (const l of b.texte.trimEnd().split("\n")) console.log(`${nom} | ${l.replace(/[\x00-\x08\x0b-\x1f\x7f]/g, "")}`);
      }
      fs.writeFileSync(marque, String(apres));
    }
    if (envois.length < 10) return d;
  }
}

async function main([quoi, numero, ...reste]) {
  if (quoi === "cles") {
    if (fs.existsSync(FICHIER)) throw new Error(`${FICHIER} existe déjà : les refaire rendrait les apps installées muettes`);
    fs.mkdirSync(DOSSIER, { recursive: true, mode: 0o700 });
    const x = crypto.generateKeyPairSync("x25519"), e = crypto.generateKeyPairSync("ed25519"), pem = (k) => k.export({ type: "pkcs8", format: "pem" });
    fs.writeFileSync(FICHIER, JSON.stringify({ chiffre: pem(x.privateKey), ordres: pem(e.privateKey) }), { mode: 0o600 });
    fs.writeFileSync(path.join(ICI, "chiffre.pub"), brut(x.publicKey).toString("base64") + "\n");
    fs.writeFileSync(path.join(ICI, "ordres.pub"), brut(e.publicKey).toString("base64") + "\n");
    return console.log("clés créées");
  }
  if (quoi === "liste") {
    for (const c of await api("GET", "clients")) console.log(`${c.id.slice(0, 8).toUpperCase()}  vu ${heure(c.dernier)}  depuis ${heure(c.premier)}  ${(c.octets / 1e6).toFixed(1)} Mo`);
    return;
  }
  const id = await trouver(numero);
  if (quoi === "lire") return console.log(`rangé dans ${await lire(id, reste.includes("--tout"))}`);
  if (quoi === "effacer") { await api("DELETE", `client?id=${id}`); return console.log("effacé du serveur"); }
  if (quoi === "demander") {
    const [op, ...p] = reste, t = Date.now();
    const ordre = { id, n: t, op, params: Object.fromEntries(p.map((x) => [x.slice(0, x.indexOf("=")), x.slice(x.indexOf("=") + 1)])), expire: Math.floor(t / 1000) + 900 };
    await api("POST", "ordre", JSON.stringify(signerOrdre(ordre, lireCles().ordres)));
    await api("POST", `direct?id=${id}&secondes=300`, "");
    return console.log("demandé : la réponse arrive au prochain passage de l'app (2 min au plus), puis « lire »");
  }
  if (quoi === "suivre") {
    const fin = Date.now() + Number(reste[0] || 5) * 60000;
    while (Date.now() < fin) { await api("POST", `direct?id=${id}&secondes=60`, ""); await lire(id); await new Promise((r) => setTimeout(r, 4000)); }
    return;
  }
  throw new Error("cles, liste, lire, suivre, demander ou effacer");
}
if (process.argv[1] && fs.realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) main(process.argv.slice(2)).catch((e) => { console.error(e.message); process.exit(1); });
