// Service de passage de l'aide à distance (voir README.md). Il range des envois chiffrés et des ordres signés, sans
// pouvoir lire les uns ni fabriquer les autres.
const TAILLE_MAX = 1_000_000, PAR_INSTALLATION = 60_000_000, EN_TOUT = 3_000_000_000, GARDE_S = 14 * 86400;

const rep = (v, status = 200) => new Response(JSON.stringify(v), { status, headers: { "Content-Type": "application/json", "Cache-Control": "no-store" } });
const hex = (o) => [...new Uint8Array(o)].map((b) => b.toString(16).padStart(2, "0")).join("");
const sha = async (o) => hex(await crypto.subtle.digest("SHA-256", typeof o === "string" ? new TextEncoder().encode(o) : o));
const octets = (b64) => Uint8Array.from(atob(b64.trim()), (c) => c.charCodeAt(0));
const maintenant = () => Math.floor(Date.now() / 1000);

// Le numéro d'une installation est tiré de son secret : sans lui, on n'écrit ni n'efface sous ce numéro.
async function installation(req) {
  const id = req.headers.get("X-Id") || "", jeton = req.headers.get("X-Jeton") || "";
  return /^[0-9a-f]{16}$/.test(id) && /^[0-9a-f]{48}$/.test(jeton) && (await sha(jeton)).slice(0, 16) === id ? id : null;
}

// Le développeur signe chaque demande : méthode, adresse, heure et contenu.
async function developpeur(req, url, corps, env) {
  const [t, signature] = (req.headers.get("X-Signature") || "").split(".");
  if (!signature || Math.abs(maintenant() - Number(t)) > 120) return false;
  try {
    const cle = await crypto.subtle.importKey("raw", octets(env.CLE_ORDRES), { name: "Ed25519" }, false, ["verify"]);
    const texte = `ios-scrcpy lecture\n${req.method}\n${url.pathname}${url.search}\n${t}\n${await sha(corps)}`;
    return await crypto.subtle.verify("Ed25519", cle, octets(signature), new TextEncoder().encode(texte));
  } catch { return false; }
}

async function ordresDe(db, id) {
  const t = maintenant();
  const [client, ordres] = await db.batch([
    db.prepare("SELECT direct FROM clients WHERE id = ?").bind(id),
    db.prepare("SELECT charge, signature FROM ordres WHERE id = ? AND expire > ? ORDER BY n LIMIT 10").bind(id, t),
  ]);
  return { direct: (client.results[0]?.direct || 0) > t, ordres: ordres.results };
}
const effacer = (db, id) => db.batch(["envois", "ordres", "clients"].map((t) => db.prepare(`DELETE FROM ${t} WHERE id = ?`).bind(id)));

// Ce qui a plus de 14 jours est effacé : chaque nuit, et au plus une fois par heure quand une demande passe
let nettoyeA = 0;
async function nettoyer(db) {
  nettoyeA = Date.now();
  const limite = maintenant() - GARDE_S;
  await db.batch([
    db.prepare("DELETE FROM envois WHERE recu < ?").bind(limite),
    db.prepare("DELETE FROM ordres WHERE expire < ?").bind(maintenant()),
    db.prepare("DELETE FROM clients WHERE dernier < ?").bind(limite),
    db.prepare("UPDATE clients SET octets = (SELECT COALESCE(SUM(LENGTH(corps)), 0) FROM envois WHERE envois.id = clients.id)"),
  ]);
}

export default {
  async fetch(req, env, ctx) {
    if (Date.now() - nettoyeA > 3600_000) { nettoyeA = Date.now(); ctx?.waitUntil(nettoyer(env.DB)); }
    const url = new URL(req.url), route = `${req.method} ${url.pathname}`, db = env.DB;
    if (route === "GET /") return new Response("ios-scrcpy : aide à distance\n");
    if (Number(req.headers.get("Content-Length") || 0) > TAILLE_MAX) return rep({ erreur: "trop gros" }, 413);
    const corps = await req.arrayBuffer();
    if (corps.byteLength > TAILLE_MAX) return rep({ erreur: "trop gros" }, 413);

    if (url.pathname.startsWith("/v1/op/")) {
      if (!(await developpeur(req, url, corps, env))) return rep({ erreur: "refusé" }, 403);
      const q = url.searchParams, id = q.get("id");
      if (route === "GET /v1/op/clients") return rep((await db.prepare("SELECT * FROM clients ORDER BY dernier DESC LIMIT 500").all()).results);
      if (route === "GET /v1/op/envois") {
        const r = await db.prepare("SELECT n, recu, corps FROM envois WHERE id = ? AND n > ? ORDER BY n LIMIT 10").bind(id, Number(q.get("apres") || 0)).all();
        return rep(r.results.map((e) => ({ n: e.n, recu: e.recu, corps: btoa(Array.from(new Uint8Array(e.corps), (b) => String.fromCharCode(b)).join("")) })));
      }
      if (route === "POST /v1/op/ordre") {
        const o = JSON.parse(new TextDecoder().decode(corps)), c = JSON.parse(o.charge);
        await db.prepare("INSERT OR REPLACE INTO ordres (id, n, charge, signature, expire) VALUES (?, ?, ?, ?, ?)").bind(c.id, c.n, o.charge, o.signature, c.expire).run();
        return rep({ ok: true });
      }
      if (route === "POST /v1/op/direct") {
        await db.prepare("UPDATE clients SET direct = ? WHERE id = ?").bind(maintenant() + Math.min(3600, Number(q.get("secondes") || 0)), id).run();
        return rep({ ok: true });
      }
      if (route === "DELETE /v1/op/client") { await effacer(db, id); return rep({ ok: true }); }
      return rep({ erreur: "inconnu" }, 404);
    }

    const id = await installation(req);
    if (!id) return rep({ erreur: "refusé" }, 403);
    if (env.FREIN && !(await env.FREIN.limit({ key: req.headers.get("CF-Connecting-IP") || id })).success) return rep({ erreur: "trop de demandes" }, 429);
    const t = maintenant();
    if (route === "GET /v1/attente") {
      await db.prepare("UPDATE clients SET dernier = ? WHERE id = ?").bind(t, id).run();
      return rep(await ordresDe(db, id));
    }
    if (route === "POST /v1/envoi") {
      const [moi, tout] = (await db.batch([db.prepare("SELECT octets FROM clients WHERE id = ?").bind(id), db.prepare("SELECT SUM(octets) AS o FROM clients")])).map((r) => r.results[0]);
      if ((tout?.o || 0) > EN_TOUT) return rep({ erreur: "plus de place" }, 507);
      if ((moi?.octets || 0) > PAR_INSTALLATION) {
        // les plus anciens laissent la place
        await db.prepare("DELETE FROM envois WHERE id = ?1 AND n <= (SELECT MIN(n) + (MAX(n) - MIN(n)) / 2 FROM envois WHERE id = ?1)").bind(id).run();
        await db.prepare("UPDATE clients SET octets = (SELECT COALESCE(SUM(LENGTH(corps)), 0) FROM envois WHERE id = ?1) WHERE id = ?1").bind(id).run();
      }
      await db.batch([
        db.prepare("INSERT INTO envois (id, recu, corps) VALUES (?, ?, ?)").bind(id, t, corps),
        db.prepare("INSERT INTO clients (id, premier, dernier, octets, direct) VALUES (?1, ?2, ?2, ?3, 0) ON CONFLICT (id) DO UPDATE SET dernier = ?2, octets = octets + ?3").bind(id, t, corps.byteLength),
      ]);
      return rep(await ordresDe(db, id));
    }
    if (route === "DELETE /v1/moi") { await effacer(db, id); return rep({ ok: true }); }
    return rep({ erreur: "inconnu" }, 404);
  },

  scheduled: (_, env) => nettoyer(env.DB),
};
