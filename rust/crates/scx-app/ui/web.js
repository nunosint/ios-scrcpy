// Version web de l'app. Deux sites la servent sous /app/ :
// - le site d'un serveur (sa ferme) : une seule machine, l'API de la ferme à la même adresse ;
// - le site du Mac (window.scxSite = "mac") : toutes les machines de l'app, le Mac relaie l'API de chaque ferme
//   (/api/m/<machine>/<route>) par ses propres liaisons.
// Le jeton arrive une fois dans l'adresse (#jeton=…, jamais envoyé au serveur) ou par la page de connexion, puis
// reste dans ce navigateur. Ce qui ne concerne que l'app du Mac (serveurs, compte Apple, ferme locale…) n'est pas
// proposé.
(() => {
  const MAC = window.scxSite === "mac";
  const dieze = new URLSearchParams(location.hash.slice(1));
  if (dieze.get("jeton")) {
    localStorage.setItem("scx_jeton", dieze.get("jeton"));
    history.replaceState(null, "", location.pathname);
  }
  const jeton = () => localStorage.getItem("scx_jeton") || "";
  // nom court du serveur (serveur1.exemple.ts.net → serveur1) ; une adresse IP ne dit rien : « ferme »
  const machine = /^[\d.:[\]]+$/.test(location.hostname) || location.hostname === "localhost" ? "ferme" : location.hostname.split(".")[0];
  const base = (m) => (MAC && m ? `/api/m/${encodeURIComponent(m)}/` : "/api/");

  // ------------------------------------------------------------ connexion
  // Une page à part, avant l'app. Site d'un serveur : le jeton de sa ferme. Site du Mac : mot de passe ou clé
  // d'accès, « appareil de confiance » pour rester connecté 90 jours (sinon 12 h) ; le jeton de la ferme du Mac sert
  // de premier accès, puis la page propose de choisir un mot de passe et d'ajouter une clé d'accès.
  const b64u = (o) => btoa(String.fromCharCode(...new Uint8Array(o))).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  const octetsB64u = (s) => Uint8Array.from(atob(s.replace(/-/g, "+").replace(/_/g, "/").padEnd(Math.ceil(s.length / 4) * 4, "=")), (c) => c.charCodeAt(0));
  // une clé d'accès s'attache à un nom de domaine : pas sur une adresse IP
  const clesPossibles = () => !!(window.PublicKeyCredential && navigator.credentials && isSecureContext) && !/^[\d.:[\]]+$/.test(location.hostname);
  const esc = (t) => String(t).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
  async function appelBrut(route, corps) {
    const r = await fetch(`/api/${route}${jeton() ? `?${new URLSearchParams({ jeton: jeton() })}` : ""}`, corps === undefined ? {} : {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(corps),
    });
    const v = await r.json().catch(() => ({}));
    if (!r.ok) throw v.erreur || `Le Mac répond ${r.status}`;
    return v;
  }
  // inscription d'une clé d'accès sur cet appareil (connecté)
  async function ajouterCle() {
    const o = await appelBrut("securite/cle", {});
    const cred = await navigator.credentials.create({ publicKey: {
      challenge: octetsB64u(o.defi), rp: { id: o.rp, name: "ios-scrcpy" },
      user: { id: octetsB64u(o.utilisateur), name: "ios-scrcpy", displayName: "ios-scrcpy" },
      pubKeyCredParams: [{ type: "public-key", alg: -7 }],
      authenticatorSelection: { residentKey: "preferred", userVerification: "preferred" },
      excludeCredentials: o.exclure.map((id) => ({ type: "public-key", id: octetsB64u(id) })),
      attestation: "none", timeout: 120000,
    } });
    const rep = cred.response;
    if (!rep.getPublicKey) throw "Ce navigateur ne sait pas encore créer de clé d'accès ici";
    await appelBrut("securite/cle/fin", { id: cred.id, publique: b64u(rep.getPublicKey()), alg: rep.getPublicKeyAlgorithm(), client: b64u(rep.clientDataJSON) });
  }
  async function connexionCle(confiance) {
    const o = await appelBrut("connexion/cle", {});
    const cred = await navigator.credentials.get({ publicKey: {
      challenge: octetsB64u(o.defi), rpId: o.rp, userVerification: "preferred", timeout: 120000,
      allowCredentials: o.cles.map((id) => ({ type: "public-key", id: octetsB64u(id) })),
    } });
    const r = cred.response;
    return appelBrut("connexion/cle/fin", { id: cred.id, client: b64u(r.clientDataJSON), auth: b64u(r.authenticatorData), signature: b64u(r.signature), confiance });
  }
  const erreurCle = (e) => (e && e.name === "NotAllowedError") ? "Clé d'accès annulée" : (e && e.name === "InvalidStateError") ? "Cet appareil a déjà une clé d'accès pour ce Mac" : String(e?.message || e);

  const ICONES = {
    tel: '<rect x="6" y="2" width="12" height="20" rx="3"/><path d="M11 18h2"/>',
    oeil: '<path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12Z"/><circle cx="12" cy="12" r="3"/>',
    cle: '<circle cx="8" cy="15" r="4"/><path d="m10.8 12.2 9.2-9.2M17 6l3 3M14 9l2 2"/>',
    ok: '<path d="m5 12 5 5 9-10"/>',
  };
  const svg = (k) => `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">${ICONES[k]}</svg>`;
  function styleConnexion() {
    if (document.getElementById("style-connexion")) return;
    const style = document.createElement("style");
    style.id = "style-connexion";
    style.textContent = `
      #connexion { position: fixed; inset: 0; z-index: 100; display: grid; place-items: center; overflow-y: auto; padding: calc(24px + env(safe-area-inset-top)) 20px calc(24px + env(safe-area-inset-bottom));
        background: radial-gradient(120% 70% at 50% -10%, rgb(47 107 255 / 22%), transparent 60%), #0d0d0f; color: #f4f4f6;
        font: 15px/1.45 Manrope, -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif; -webkit-font-smoothing: antialiased; }
      #connexion form { width: min(380px, 100%); display: grid; gap: 14px; animation: cx-entre .35s cubic-bezier(.2,.8,.2,1); }
      #connexion .logo { width: 62px; height: 62px; border-radius: 18px; display: grid; place-items: center; margin: 0 auto 6px;
        background: linear-gradient(160deg, #4d82ff, #2f6bff 55%, #1d4fd6); box-shadow: 0 12px 40px rgb(47 107 255 / 40%), inset 0 1px 0 rgb(255 255 255 / 25%); }
      #connexion .logo svg { width: 30px; height: 30px; color: #fff; }
      #connexion .logo.vert { background: linear-gradient(160deg, #3ddc84, #1fae5b); box-shadow: 0 12px 40px rgb(31 174 91 / 35%); }
      #connexion h1 { margin: 0; text-align: center; font-size: 26px; font-weight: 800; letter-spacing: -.02em; }
      #connexion .sous { margin: -6px 0 10px; text-align: center; color: #9b9ba3; }
      #connexion label.etiquette { font-size: 13px; font-weight: 700; color: #9b9ba3; }
      #connexion .champ { position: relative; }
      #connexion input[type=password], #connexion input[type=text] { width: 100%; box-sizing: border-box; height: 52px; padding: 0 52px 0 16px; border-radius: 14px; border: 1px solid #3a3a40;
        background: #1c1c1f; color: #f4f4f6; font: inherit; font-size: 17px; outline: none; transition: border-color .15s, box-shadow .15s; }
      #connexion input:focus { border-color: #2f6bff; box-shadow: 0 0 0 4px rgb(47 107 255 / 18%); }
      #connexion .voir { position: absolute; right: 6px; top: 6px; width: 40px; height: 40px; border: 0; border-radius: 10px; background: none; color: #9b9ba3; display: grid; place-items: center; cursor: pointer; }
      #connexion .voir svg { width: 20px; height: 20px; }
      #connexion .confiance { display: flex; gap: 12px; align-items: flex-start; padding: 12px 14px; border-radius: 14px; background: #161619; border: 1px solid #26262b; cursor: pointer; }
      #connexion .confiance input { appearance: none; flex: none; width: 22px; height: 22px; margin: 1px 0 0; border-radius: 7px; border: 1.5px solid #4a4a52; background: #1c1c1f; display: grid; place-items: center; cursor: pointer; }
      #connexion .confiance input:checked { background: #2f6bff; border-color: #2f6bff; }
      #connexion .confiance input:checked::after { content: ""; width: 6px; height: 11px; border: solid #fff; border-width: 0 2.2px 2.2px 0; transform: translateY(-1px) rotate(45deg); }
      #connexion .confiance b { display: block; font-size: 14.5px; }
      #connexion .confiance span { display: block; color: #8b8b93; font-size: 12.5px; line-height: 1.4; margin-top: 2px; }
      #connexion .bouton { height: 52px; border: 0; border-radius: 14px; background: #2f6bff; color: #fff; font: inherit; font-size: 16px; font-weight: 700; cursor: pointer;
        display: flex; align-items: center; justify-content: center; gap: 10px; transition: background .15s, transform .1s; }
      #connexion .bouton svg { width: 20px; height: 20px; }
      #connexion .bouton:active { transform: scale(.98); }
      #connexion .bouton:disabled { opacity: .55; }
      #connexion .bouton.second { background: #1f1f23; border: 1px solid #34343a; color: #f4f4f6; }
      #connexion .lien { border: 0; background: none; color: #8b8b93; font: inherit; font-size: 14px; font-weight: 600; cursor: pointer; padding: 6px; }
      #connexion .ou { display: flex; align-items: center; gap: 12px; color: #6c6c74; font-size: 12.5px; }
      #connexion .ou::before, #connexion .ou::after { content: ""; flex: 1; height: 1px; background: #26262b; }
      #connexion .tourne { width: 18px; height: 18px; border: 2px solid rgb(255 255 255 / 35%); border-top-color: #fff; border-radius: 50%; animation: cx-tourne .7s linear infinite; }
      #connexion .erreur { min-height: 20px; margin: -4px 0 0; color: #ff6b6b; font-size: 13.5px; font-weight: 600; text-align: center; }
      #connexion .aide { margin: 4px 0 0; color: #6c6c74; font-size: 12.5px; text-align: center; line-height: 1.55; }
      #connexion code { font-family: ui-monospace, Menlo, monospace; font-size: 12px; color: #9b9ba3; }
      #connexion.refuse form { animation: cx-non .4s; }
      @keyframes cx-entre { from { opacity: 0; transform: translateY(12px); } }
      @keyframes cx-tourne { to { transform: rotate(360deg); } }
      @keyframes cx-non { 20%, 60% { transform: translateX(-8px); } 40%, 80% { transform: translateX(8px); } }`;
    document.head.appendChild(style);
  }
  // une étape de la page de connexion : html du formulaire, puis branchement
  function etape(html, brancher) {
    styleConnexion();
    let page = document.getElementById("connexion");
    if (!page) { page = document.createElement("div"); page.id = "connexion"; document.body.appendChild(page); }
    page.innerHTML = `<form autocomplete="on" novalidate>${html}</form>`;
    const form = page.querySelector("form");
    const erreur = form.querySelector(".erreur");
    const dire = (m) => {
      if (erreur) erreur.textContent = m;
      page.classList.remove("refuse"); void page.offsetWidth; page.classList.add("refuse");
    };
    // un bouton occupé le temps d'une action ; l'erreur dite sur place
    const occupe = async (bouton, texte, f) => {
      const avant = bouton.innerHTML;
      form.querySelectorAll("button").forEach((b) => (b.disabled = true));
      bouton.innerHTML = `<span class="tourne"></span>${texte}`;
      if (erreur) erreur.textContent = "";
      try { await f(); } catch (e) { dire(typeof e === "string" ? e : erreurCle(e)); }
      if (bouton.isConnected) { bouton.innerHTML = avant; form.querySelectorAll("button").forEach((b) => (b.disabled = false)); }
    };
    form.querySelectorAll(".voir").forEach((v) => v.onclick = () => { const c = v.previousElementSibling; c.type = c.type === "password" ? "text" : "password"; c.focus(); });
    brancher(form, occupe, dire);
    setTimeout(() => form.querySelector("input:not([type=checkbox])")?.focus(), 60);
  }
  const champMdp = (id, nom, auto, place = "") => `<div class="champ"><input id="${id}" name="${nom}" type="password" autocomplete="${auto}" autocapitalize="off" autocorrect="off" spellcheck="false" placeholder="${place}">
    <button type="button" class="voir" aria-label="Afficher">${svg("oeil")}</button></div>`;
  const entrer = (j) => { localStorage.setItem("scx_jeton", j); location.reload(); };

  let connexionOuverte = false;
  async function pageConnexion(message = "") {
    if (connexionOuverte) return;
    connexionOuverte = true;
    if (!MAC) return pageJeton(message);
    let infos = { mot_de_passe: false, cles: false };
    try { infos = await appelBrut("connexion"); } catch { message ||= "Le Mac ne répond pas : l'app ios-scrcpy est-elle ouverte ?"; }
    const confianceAvant = localStorage.getItem("scx_confiance") === "1";
    const avecCle = infos.cles && clesPossibles();
    etape(`<div class="logo">${svg("tel")}</div>
      <h1>ios-scrcpy</h1>
      <p class="sous">Toute ta flotte, depuis ce Mac</p>
      ${avecCle ? `<button type="button" class="bouton" data-cle>${svg("cle")}Se connecter avec une clé d'accès</button><div class="ou">ou</div>` : ""}
      <input type="text" name="username" value="ios-scrcpy" autocomplete="username" hidden>
      <label class="etiquette" for="cx-mdp">${infos.mot_de_passe ? "Mot de passe" : "Code d'accès"}</label>
      ${champMdp("cx-mdp", "password", "current-password")}
      <label class="confiance"><input type="checkbox" name="confiance" ${confianceAvant ? "checked" : ""}><div><b>Appareil de confiance</b><span>Rester connecté 90 jours sur cet appareil. Sinon, la connexion s'arrête après 12 heures.</span></div></label>
      <p class="erreur" role="alert">${esc(message)}</p>
      <button type="submit" class="bouton ${avecCle ? "second" : ""}">Se connecter</button>
      <p class="aide">${infos.mot_de_passe ? "Mot de passe oublié : le jeton de la ferme du Mac marche toujours" : "Première connexion : le jeton de la ferme du Mac"}<br>(« Copier le lien web » dans l'app, ou le fichier <code>~/ios-ferme/jeton-chef</code>).</p>`,
    (form, occupe) => {
      const confiance = () => { const c = form.confiance.checked; localStorage.setItem("scx_confiance", c ? "1" : "0"); return c; };
      form.onsubmit = (e) => {
        e.preventDefault();
        const mdp = form.querySelector("#cx-mdp").value;
        if (!mdp.trim()) return;
        occupe(form.querySelector("[type=submit]"), "Connexion…", async () => {
          let r;
          try { r = await appelBrut("connexion/mdp", { mdp, confiance: confiance() }); }
          catch (e) { form.querySelector("#cx-mdp").select(); throw typeof e === "string" ? e : "Mac injoignable : es-tu sur ton réseau Tailscale ?"; }
          localStorage.setItem("scx_jeton", r.jeton);
          if (r.choisir_mdp) return pageChoisirMdp();
          location.reload();
        });
      };
      const cle = form.querySelector("[data-cle]");
      if (cle) cle.onclick = () => occupe(cle, "Clé d'accès…", async () => entrer((await connexionCle(confiance())).jeton));
    });
  }
  // après un premier accès par le jeton : un mot de passe à soi, puis une clé d'accès
  function pageChoisirMdp() {
    etape(`<div class="logo vert">${svg("ok")}</div>
      <h1>Connecté</h1>
      <p class="sous">Choisis un mot de passe pour les prochaines fois</p>
      <input type="text" name="username" value="ios-scrcpy" autocomplete="username" hidden>
      <label class="etiquette" for="cx-n1">Nouveau mot de passe</label>
      ${champMdp("cx-n1", "new-password", "new-password", "6 caractères au moins")}
      <label class="etiquette" for="cx-n2">Encore une fois</label>
      ${champMdp("cx-n2", "new-password-2", "new-password")}
      <p class="erreur" role="alert"></p>
      <button type="submit" class="bouton">Enregistrer</button>
      <button type="button" class="lien" data-plus-tard>Plus tard</button>`,
    (form, occupe, dire) => {
      form.querySelector("[data-plus-tard]").onclick = () => pageProposerCle();
      form.onsubmit = (e) => {
        e.preventDefault();
        const a = form.querySelector("#cx-n1").value, b = form.querySelector("#cx-n2").value;
        if ([...a].length < 6) return dire("Au moins 6 caractères");
        if (a !== b) return dire("Les deux mots de passe ne sont pas pareils");
        occupe(form.querySelector("[type=submit]"), "Enregistrement…", async () => { await appelBrut("securite/mdp", { mdp: a }); pageProposerCle(); });
      };
    });
  }
  function pageProposerCle() {
    if (!clesPossibles()) return location.reload();
    etape(`<div class="logo">${svg("cle")}</div>
      <h1>Clé d'accès</h1>
      <p class="sous">Face ID, Touch ID ou le code de cet appareil, à la place du mot de passe.</p>
      <p class="erreur" role="alert"></p>
      <button type="button" class="bouton" data-ajouter>${svg("cle")}Créer une clé d'accès</button>
      <button type="button" class="lien" data-passer>Pas maintenant</button>`,
    (form, occupe) => {
      form.querySelector("[data-passer]").onclick = () => location.reload();
      const b = form.querySelector("[data-ajouter]");
      b.onclick = () => occupe(b, "Création…", async () => { await ajouterCle(); location.reload(); });
    });
  }
  // site d'un serveur : le jeton de sa ferme, vérifié avant d'entrer
  function pageJeton(message) {
    etape(`<div class="logo">${svg("tel")}</div>
      <h1>ios-scrcpy</h1>
      <p class="sous">Ferme ${esc(machine)}</p>
      <label class="etiquette" for="cx-mdp">Code d'accès</label>
      ${champMdp("cx-mdp", "password", "current-password")}
      <p class="erreur" role="alert">${esc(message)}</p>
      <button type="submit" class="bouton">Se connecter</button>
      <p class="aide">Le jeton de cette ferme : « Copier le lien web » dans l'app du Mac,<br>ou le fichier <code>~/ios-ferme/jeton-chef</code> du serveur.</p>`,
    (form, occupe) => {
      form.onsubmit = (e) => {
        e.preventDefault();
        const j = form.querySelector("#cx-mdp").value.trim();
        if (!j) return;
        occupe(form.querySelector("[type=submit]"), "Connexion…", async () => {
          let r;
          try { r = await fetch(`/api/ferme?${new URLSearchParams({ jeton: j })}`); } catch { throw "Serveur injoignable : es-tu sur ton réseau Tailscale ?"; }
          if (r.status === 403) { form.querySelector("#cx-mdp").select(); throw "Code refusé"; }
          if (!r.ok) throw (await r.json().catch(() => ({}))).erreur || `Le serveur répond ${r.status}`;
          entrer(j);
        });
      };
    });
  }
  async function deconnecter() {
    if (MAC) await appelBrut("deconnexion", {}).catch(() => {});
    localStorage.removeItem("scx_jeton");
    location.reload();
  }

  // ------------------------------------------------------------ réglages › sécurité (site du Mac)
  // Le panneau est rendu par l'app (#securite-web, vide) : rempli ici, et de nouveau à chaque rendu de la page.
  let securite = null, lueA = 0;
  const depuis = (t) => {
    const s = Math.max(0, Date.now() / 1000 - t);
    return s < 90 ? "à l'instant" : s < 3600 ? `il y a ${Math.round(s / 60)} min` : s < 86400 ? `il y a ${Math.round(s / 3600)} h` : `il y a ${Math.round(s / 86400)} j`;
  };
  function htmlSecurite() {
    if (!securite) return `<div class="pref"><div><b>Sécurité</b><p>Chargement…</p></div></div>`;
    const s = securite;
    const ligne = (titre, texte, bouton) => `<div class="pref"><div><b>${titre}</b><p>${texte}</p></div>${bouton}</div>`;
    let h = ligne("Mot de passe", s.mot_de_passe ? "Pour se connecter au site de ce Mac." : "Aucun : la connexion se fait avec le jeton de la ferme du Mac.",
      `<button class="btn" data-sec="mdp">${s.mot_de_passe ? "Changer" : "Choisir"}</button>`);
    h += ligne("Clés d'accès", s.cles.length ? s.cles.map((c) => `${esc(c.nom)} · ajoutée ${depuis(c.cree)} <button class="btn petit" data-sec="retirer-cle" data-id="${esc(c.id)}">Retirer</button>`).join("<br>")
      : "Face ID, Touch ID ou le code de l'appareil, à la place du mot de passe.",
      clesPossibles() ? `<button class="btn" data-sec="cle">Ajouter</button>` : "");
    h += `<div class="pref appareils-web"><div><b>Appareils connectés</b><p>Appareil de confiance : 90 jours sans se reconnecter. Les autres : 12 heures.</p>
      <ul>${s.appareils.map((a) => `<li><span><b>${esc(a.nom)}${a.actuel ? ` <em>· cet appareil</em>` : ""}</b><small>${a.confiance ? "De confiance" : "Session"} · ${esc(a.par)} · vu ${depuis(a.vu)}</small></span>
        ${a.actuel ? "" : `<button class="btn petit" data-sec="retirer-appareil" data-id="${esc(a.id)}">Déconnecter</button>`}</li>`).join("") || "<li><span><small>Aucun</small></span></li>"}</ul></div></div>`;
    h += ligne("Se déconnecter", "Oublie la connexion sur cet appareil.", `<button class="btn" data-sec="sortir">Se déconnecter</button>`);
    return h;
  }
  function remplirSecurite() {
    for (const el of document.querySelectorAll("#securite-web:not([data-rempli])")) { el.dataset.rempli = "1"; el.innerHTML = htmlSecurite(); }
    if (Date.now() - lueA > 15000 && document.getElementById("securite-web")) relireSecurite();
  }
  async function relireSecurite() {
    lueA = Date.now();
    try { securite = await appelBrut("securite"); } catch { return; }
    for (const el of document.querySelectorAll("#securite-web")) el.innerHTML = htmlSecurite();
  }
  function feuille(html, brancher) {
    const fond = document.createElement("div");
    fond.className = "modale-fond";
    fond.innerHTML = `<form class="modale feuille-web" novalidate>${html}</form>`;
    const fermer = () => fond.remove();
    fond.addEventListener("click", (e) => { if (e.target === fond || e.target.closest("[data-non]")) fermer(); });
    document.body.appendChild(fond);
    brancher(fond.querySelector("form"), fermer);
    setTimeout(() => fond.querySelector("input")?.focus(), 60);
  }
  function changerMdp() {
    feuille(`<h3>${securite?.mot_de_passe ? "Changer le mot de passe" : "Choisir un mot de passe"}</h3>
      <input type="text" name="username" value="ios-scrcpy" autocomplete="username" hidden>
      <input type="password" name="n1" autocomplete="new-password" placeholder="Nouveau mot de passe (6 caractères au moins)">
      <input type="password" name="n2" autocomplete="new-password" placeholder="Encore une fois">
      <p class="erreur-web"></p>
      <div class="actions"><button type="button" class="btn" data-non>Annuler</button><button type="submit" class="btn prim">Enregistrer</button></div>`,
    (form, fermer) => {
      const dire = (m) => (form.querySelector(".erreur-web").textContent = m);
      form.onsubmit = async (e) => {
        e.preventDefault();
        const a = form.n1.value, b = form.n2.value;
        if ([...a].length < 6) return dire("Au moins 6 caractères");
        if (a !== b) return dire("Les deux mots de passe ne sont pas pareils");
        try { await appelBrut("securite/mdp", { mdp: a }); fermer(); relireSecurite(); } catch (err) { dire(String(err)); }
      };
    });
  }
  document.addEventListener("click", async (e) => {
    const b = e.target.closest("[data-sec]");
    if (!b) return;
    const k = b.dataset.sec;
    if (k === "mdp") return changerMdp();
    if (k === "sortir") return deconnecter();
    b.disabled = true;
    try {
      if (k === "cle") await ajouterCle();
      if (k === "retirer-cle") await appelBrut("securite/retirer", { cle: b.dataset.id });
      if (k === "retirer-appareil") await appelBrut("securite/retirer", { appareil: b.dataset.id });
    } catch (err) { alert(typeof err === "string" ? err : erreurCle(err)); }
    b.disabled = false;
    relireSecurite();
  });
  if (MAC) new MutationObserver(remplirSecurite).observe(document.documentElement, { childList: true, subtree: true });

  // ------------------------------------------------------------ appels
  async function api(route, corps, params = {}, m = null) {
    const q = new URLSearchParams({ jeton: jeton(), ...params });
    const r = await fetch(`${base(m)}${route}?${q}`, corps === undefined ? {} : {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(corps),
    });
    // site du Mac : un 403 du Mac lui-même (connexion expirée) se distingue d'un refus d'une ferme relayée
    const expiree = r.status === 403 && MAC && m && (await r.clone().json().catch(() => ({}))).erreur === "connexion expirée";
    if (r.status === 403 && (!MAC || !m || expiree)) { pageConnexion(!jeton() ? "" : MAC ? "Connexion expirée : reconnecte-toi" : "Code refusé : reconnecte-toi"); throw "connexion expirée"; }
    return r;
  }
  async function json(route, corps, params, m) {
    const r = await api(route, corps, params, m);
    const texte = await r.text();
    let v; try { v = JSON.parse(texte); } catch { v = texte; }
    if (!r.ok) throw (v && v.erreur) || `erreur ${r.status}`;
    return v;
  }
  const lireBlob = (b) => new Promise((ok, ko) => { const f = new FileReader(); f.onload = () => ok(f.result); f.onerror = ko; f.readAsDataURL(b); });
  async function octets(route, tel, m) {
    const r = await api(route, undefined, { tel }, m);
    if (!r.ok) throw `${route} : erreur ${r.status}`;
    return r.blob();
  }
  const commandes = {
    async flotte() {
      if (MAC) return json("flotte");
      try { return [{ machine, hote: location.hostname, ok: true, ferme: await json("ferme") }]; }
      catch (e) { return [{ machine, hote: location.hostname, ok: false, erreur: String(e) }]; }
    },
    geste: (a) => json(a.action, { tel: a.tel, nom: a.nom }, undefined, a.machine),
    retirer_tel: (a) => json("retirer", { tel: a.tel }, undefined, a.machine),
    signer_tel: (a) => json("signer", { tel: a.tel }, undefined, a.machine),
    signer_auto: (a) => json("signer_auto", { actif: a.actif }, undefined, a.machine),
    wda_maj_auto: (a) => json("wda_maj_auto", { actif: a.actif }, undefined, a.machine),
    raccourci_icloud: (a) => json("raccourci_icloud", { lien: a.lien }, undefined, a.machine),
    wifi_ferme: (a) => json("wifi", a.mdp ? { nom: a.nom, mdp: a.mdp } : { nom: a.nom }, undefined, a.machine),
    wifi_proxy: (a) => json("wifi_proxy", a.udid ? { udid: a.udid, proxy: a.proxy } : { proxy: a.proxy }, undefined, a.machine),
    mode_dev_auto: (a) => json("mode_dev_auto", { actif: a.actif }, undefined, a.machine),
    oublier_debranches: (a) => json("oublier_debranches", { actif: a.actif }, undefined, a.machine),
    arrivee: (a) => json(a.ajouter ? "adopter" : "ignorer", { udid: a.udid }, undefined, a.machine),
    video: (a) => json("video", { tel: a.tel, mode: a.mode }, undefined, a.machine),
    video_defaut: (a) => json("video_defaut", { mode: a.mode }, undefined, a.machine),
    video_tous: (a) => json("video_tous", { mode: a.mode }, undefined, a.machine),
    reglages_video: (a) => json("reglages_video", { reglages: a.reglages, appliquer: a.appliquer }, undefined, a.machine),
    repos: (a) => json("repos", { secondes: a.secondes }, undefined, a.machine),
    relance_decharge: (a) => json("relance_decharge", { active: a.active, seuil: a.seuil }, undefined, a.machine),
    tunnel: (a) => json("tunnel", { tel: a.tel, proxy: a.proxy, verifier: a.verifier, maj: a.maj, retirer: a.retirer }, undefined, a.machine),
    proxy_4g: (a) => json("proxy_4g", { tel: a.tel, actif: a.actif, verifier: a.verifier }, undefined, a.machine),
    renommer: (a) => json("renommer", { tel: a.tel, nom: a.nom }, undefined, a.machine),
    infos: (a) => json("infos", undefined, { tel: a.tel }, a.machine),
    setup: (a) => json(a.action === "lire" ? "setup" : `setup_${a.action}`, a.action === "lire" ? undefined : a.corps, undefined, a.machine),
    setup_image: async (a) => lireBlob(await octets("setup_image", a.tel, a.machine)),
    vignette: async (a) => lireBlob(await octets("vignette", a.tel, a.machine)),
    async capture_tel(a) {
      const lien = document.createElement("a");
      lien.href = URL.createObjectURL(await octets("capture", a.tel, a.machine));
      lien.download = `${a.tel} ${new Date().toLocaleString("fr-FR").replace(/[/:]/g, "-")}.png`;
      lien.click();
      setTimeout(() => URL.revokeObjectURL(lien.href), 10000);
      return lien.download;
    },
    // le direct : l'adresse de la session telle que la ferme la donne (Tailscale Serve en https, ou directe)
    direct: async (a) => a.url + (a.url.includes("?") ? "&" : "?") + "fenetre&integre",
    async outil_tel(a) {
      const corps = { ...(a.params || {}), tel: a.tel };
      const j = (route, c) => json(route, c, undefined, a.machine);
      if (a.op === "redemarrer") return j("redemarrer_tel", corps);
      if (a.op === "preparer") return j("preparer", corps);
      if (a.op === "presse_vers_mac") {
        const v = await j("outil", { ...corps, op: "presse_lire" });
        const texte = v.texte || "";
        await navigator.clipboard.writeText(texte);
        return { ok: true, message: texte ? `Copié dans ce navigateur (${[...texte].length} caractères)` : "Presse-papiers de l'iPhone vide" };
      }
      if (a.op === "presse_vers_tel") { const texte = await navigator.clipboard.readText(); return j("outil", { ...corps, op: "presse_ecrire", texte }); }
      if (["apps", "icones", "journal", "reseau", "ouvrir_url", "connectivite", "raccourci", "raccourci_installer", "raccourci_etat", "wifi_installer", "wifi_etat", "maj_wda", "lancer", "fermer_app", "tourner", "position", "glisser", "texte"].includes(a.op)) return j("outil", { ...corps, op: a.op });
      throw "outil inconnu";
    },
    trace_ui: async () => null,
    serveurs: async () => [],
  };
  window.scxWeb = {
    machine,
    mac: MAC,
    deconnecter,
    invoke(cmd, args = {}) {
      const f = commandes[cmd];
      return f ? f(args) : Promise.reject("pas dans la version web (app du Mac seulement)");
    },
  };
  if (!jeton()) {
    if (document.body) pageConnexion(); else addEventListener("DOMContentLoaded", () => pageConnexion());
  }
})();
