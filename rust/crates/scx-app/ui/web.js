// Version web de l'app, servie par la ferme sous /app/ : les commandes de l'app passent par l'API de la ferme
// (même adresse). Le jeton arrive une fois dans l'adresse (#jeton=…, jamais envoyé au serveur), puis reste dans
// ce navigateur. Ce qui ne concerne que l'app du Mac (serveurs, compte Apple, ferme locale…) n'est pas proposé.
(() => {
  const dieze = new URLSearchParams(location.hash.slice(1));
  if (dieze.get("jeton")) {
    localStorage.setItem("scx_jeton", dieze.get("jeton"));
    history.replaceState(null, "", location.pathname);
  }
  const jeton = () => localStorage.getItem("scx_jeton") || "";
  // nom court du serveur (serveur1.exemple.ts.net → serveur1) ; une adresse IP ne dit rien : « ferme »
  const machine = /^[\d.:[\]]+$/.test(location.hostname) || location.hostname === "localhost" ? "ferme" : location.hostname.split(".")[0];
  let demande = false;
  function demanderJeton() {
    if (demande) return;
    demande = true;
    const j = prompt("Jeton de la ferme (fichier ~/ios-ferme/jeton-chef sur le serveur, ou « Copier le lien web » dans l'app) :");
    if (j && j.trim()) { localStorage.setItem("scx_jeton", j.trim()); location.reload(); }
  }
  async function api(route, corps, params = {}) {
    const q = new URLSearchParams({ jeton: jeton(), ...params });
    const r = await fetch(`/api/${route}?${q}`, corps === undefined ? {} : {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(corps),
    });
    if (r.status === 403) { demanderJeton(); throw "jeton refusé par la ferme"; }
    return r;
  }
  async function json(route, corps, params) {
    const r = await api(route, corps, params);
    const texte = await r.text();
    let v; try { v = JSON.parse(texte); } catch { v = texte; }
    if (!r.ok) throw (v && v.erreur) || `erreur ${r.status}`;
    return v;
  }
  const lireBlob = (b) => new Promise((ok, ko) => { const f = new FileReader(); f.onload = () => ok(f.result); f.onerror = ko; f.readAsDataURL(b); });
  async function octets(route, tel) {
    const r = await api(route, undefined, { tel });
    if (!r.ok) throw `${route} : erreur ${r.status}`;
    return r.blob();
  }
  const commandes = {
    async flotte() {
      try { return [{ machine, hote: location.hostname, ok: true, ferme: await json("ferme") }]; }
      catch (e) { return [{ machine, hote: location.hostname, ok: false, erreur: String(e) }]; }
    },
    geste: (a) => json(a.action, { tel: a.tel, nom: a.nom }),
    retirer_tel: (a) => json("retirer", { tel: a.tel }),
    signer_tel: (a) => json("signer", { tel: a.tel }),
    signer_auto: (a) => json("signer_auto", { actif: a.actif }),
    arrivee: (a) => json(a.ajouter ? "adopter" : "ignorer", { udid: a.udid }),
    video: (a) => json("video", { tel: a.tel, mode: a.mode }),
    video_defaut: (a) => json("video_defaut", { mode: a.mode }),
    video_tous: (a) => json("video_tous", { mode: a.mode }),
    reglages_video: (a) => json("reglages_video", { reglages: a.reglages, appliquer: a.appliquer }),
    repos: (a) => json("repos", { secondes: a.secondes }),
    renommer: (a) => json("renommer", { tel: a.tel, nom: a.nom }),
    infos: (a) => json("infos", undefined, { tel: a.tel }),
    vignette: async (a) => lireBlob(await octets("vignette", a.tel)),
    async capture_tel(a) {
      const lien = document.createElement("a");
      lien.href = URL.createObjectURL(await octets("capture", a.tel));
      lien.download = `${a.tel} ${new Date().toLocaleString("fr-FR").replace(/[/:]/g, "-")}.png`;
      lien.click();
      setTimeout(() => URL.revokeObjectURL(lien.href), 10000);
      return lien.download;
    },
    // le direct : l'adresse de la session telle que la ferme la donne (Tailscale Serve en https, ou directe)
    direct: async (a) => a.url + (a.url.includes("?") ? "&" : "?") + "fenetre&integre",
    async outil_tel(a) {
      const corps = { ...(a.params || {}), tel: a.tel };
      if (a.op === "redemarrer") return json("redemarrer_tel", corps);
      if (a.op === "preparer") return json("preparer", corps);
      if (a.op === "presse_vers_mac") {
        const v = await json("outil", { ...corps, op: "presse_lire" });
        const texte = v.texte || "";
        await navigator.clipboard.writeText(texte);
        return { ok: true, message: texte ? `Copié dans ce navigateur (${[...texte].length} caractères)` : "Presse-papiers de l'iPhone vide" };
      }
      if (a.op === "presse_vers_tel") return json("outil", { ...corps, op: "presse_ecrire", texte: await navigator.clipboard.readText() });
      if (["apps", "lancer", "fermer_app", "tourner", "position", "glisser", "texte"].includes(a.op)) return json("outil", { ...corps, op: a.op });
      throw "outil inconnu";
    },
    trace_ui: async () => null,
    serveurs: async () => [],
  };
  window.scxWeb = {
    machine,
    invoke(cmd, args = {}) {
      const f = commandes[cmd];
      return f ? f(args) : Promise.reject("pas dans la version web (app du Mac seulement)");
    },
  };
  if (!jeton()) addEventListener("DOMContentLoaded", demanderJeton);
})();
