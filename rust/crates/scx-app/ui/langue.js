// Langue de l'interface. Le code est écrit en français ; en anglais, chaque texte affiché est remplacé à la volée
// (avant que la page ne se dessine) d'après le dictionnaire langue-en.js, produit par i18n/extraire.py --ecrire.
// Les {0}, {1}… du dictionnaire sont les valeurs du moment (nombres, noms, icônes).
(() => {
  const choix = localStorage.getItem("pref:langue") || "auto";
  const langue = choix === "auto" ? (/^fr\b/i.test(navigator.language || "") ? "fr" : "en") : choix;
  window.LANGUE = langue;
  document.documentElement.lang = langue;
  const dico = langue === "en" ? window.TRADUCTION_EN || {} : {};
  const exacts = new Map(), motifs = [];
  const echapper = (s) => s.replace(/[.*+?^$()|[\]\\]/g, "\\$&");
  for (const [fr, en] of Object.entries(dico)) {
    if (!/\{\d+\}/.test(fr)) { exacts.set(fr, en); continue; }
    const ordre = [];
    const re = "^" + echapper(fr).replace(/\\?\{(\d+)\\?\}|\{(\d+)\}/g, (_, a, b) => { ordre.push(a ?? b); return "([\\s\\S]*?)"; }) + "$";
    motifs.push({ re: new RegExp(re), ordre, en, taille: fr.length });
  }
  motifs.sort((a, b) => b.taille - a.taille);
  // Traduit un texte entier (espaces autour gardés) ; rend null s'il n'est pas dans le dictionnaire
  function traduire(texte) {
    const net = texte.replace(/\s+/g, " ").trim();
    if (!net || !/[A-Za-zÀ-ÿ]/.test(net)) return null;
    let en = exacts.get(net);
    if (en === undefined) {
      for (const m of motifs) {
        const r = m.re.exec(net);
        if (!r) continue;
        const val = {};
        m.ordre.forEach((n, i) => { val[n] = exacts.get(r[i + 1]) ?? r[i + 1]; });
        en = m.en.replace(/\{(\d+)\}/g, (_, n) => val[n] ?? "");
        en = en.replace(/\b(restarted|hidden|ready|masked|failed)s\b/g, "$1"); // pluriels français (« s ») sans objet en anglais
        break;
      }
    }
    // Texte composé (« Prêt · 100 % », « iPhone01 · serveur1 ») : chaque morceau traduit à part
    if (en === undefined && net.includes(" · ")) {
      const parts = net.split(" · ");
      const t = parts.map((x) => exacts.get(x) ?? x);
      if (t.some((x, i) => x !== parts[i])) en = t.join(" · ");
    }
    if (en === undefined || en === net) return null;
    const avant = texte.match(/^\s*/)[0], apres = texte.match(/\s*$/)[0];
    return avant + en + apres;
  }
  // App Windows : les mêmes textes, qui parlent de « ce PC » (les tutoriels, eux, décrivent vraiment un Mac)
  const surPC = (window.SCX_OS || window.scxPoste) === "windows";
  const pc = (s) => (surPC ? s.replace(/\b([Cc]e|le|du|[Tt]his|[Tt]he) Mac\b/g, "$1 PC").replace("le Finder", "l'Explorateur") : s);
  function rendre(texte, el) {
    const t = (langue === "en" ? traduire(texte) : null) ?? texte;
    const r = el && el.closest && el.closest(".tuto") ? t : pc(t);
    return r === texte ? null : r;
  }
  window.tr = (texte) => rendre(String(texte)) ?? texte;
  if (!surPC && (langue !== "en" || !exacts.size)) return;
  const ATTRS = ["title", "placeholder", "aria-label", "data-tip"];
  // Zones jamais traduites. Un champ garde ce qui y est tapé (contenu d'un textarea compris), mais son texte
  // d'aide (placeholder), ses infobulles et le libellé d'un bouton <input> se traduisent.
  const BRUT = "script, style, pre, code, .selectionnable, [data-brut]";
  const ignorer = (el) => el && el.closest && el.closest(BRUT);
  const ignorerTexte = (el) => el && el.closest && el.closest("textarea, " + BRUT);
  function attributs(e) {
    if (ignorer(e)) return;
    for (const a of ATTRS) {
      const v = e.getAttribute(a);
      if (v) { const t = rendre(v, e); if (t !== null) e.setAttribute(a, t); }
    }
    if (e.tagName === "INPUT" && (e.type === "submit" || e.type === "button") && e.value) { const t = rendre(e.value, e); if (t !== null) e.value = t; }
  }
  function noeud(n) {
    if (n.nodeType === 3) {
      if (ignorerTexte(n.parentElement)) return;
      const t = rendre(n.nodeValue, n.parentElement);
      if (t !== null) n.nodeValue = t;
    } else if (n.nodeType === 1) {
      if (ignorer(n)) return;
      attributs(n);
      const w = document.createTreeWalker(n, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
      let c = w.nextNode();
      while (c) {
        if (c.nodeType === 3) noeud(c);
        else attributs(c);
        c = w.nextNode();
      }
    }
  }
  // pour un rendu comparé à ce qui est affiché (app.js, traduire) : les mêmes textes des deux côtés
  window.traduireDom = (e) => { for (const n of [...e.childNodes]) noeud(n); };
  const obs = new MutationObserver((liste) => {
    for (const m of liste) {
      if (m.type === "characterData") noeud(m.target);
      else if (m.type === "attributes") { const v = m.target.getAttribute(m.attributeName); const t = v && rendre(v, m.target); if (t) m.target.setAttribute(m.attributeName, t); }
      else m.addedNodes.forEach(noeud);
    }
  });
  const demarrer = () => { noeud(document.body); obs.observe(document.body, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ATTRS }); };
  if (document.body) demarrer(); else document.addEventListener("DOMContentLoaded", demarrer);
  const titre = rendre(document.title); if (titre) document.title = titre;
})();
