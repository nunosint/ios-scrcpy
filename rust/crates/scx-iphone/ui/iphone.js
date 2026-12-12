// App de l'iPhone : la page ne fait qu'afficher ce que rend le Rust (crates/scx-iphone/src/vue.rs) et lui
// transmettre les touchers. Icônes : ui/icones.js de l'app Mac ; traduction : ui/langue.js (même dictionnaire).
"use strict";
(() => {
  const envoyer = (m) => { try { window.webkit.messageHandlers.scx.postMessage(JSON.stringify(m)); } catch (e) { /* hors de l'app */ } };
  const dessinerIcones = (racine) => {
    for (const s of racine.querySelectorAll("svg[data-ic]")) {
      const chemins = (window.ICONES_TRAIT || {})[s.dataset.ic] || "";
      if (s.innerHTML !== chemins) s.innerHTML = chemins;
    }
  };
  // remplace le contenu d'un bloc seulement s'il a changé (pas de clignotement toutes les 2 s)
  const derniers = {};
  const remplacer = (id, html, haut) => {
    if (derniers[id] === html) return;
    derniers[id] = html;
    const el = document.getElementById(id);
    if (!el) return;
    el.innerHTML = html;
    dessinerIcones(el);
    if (haut) el.scrollTop = 0;
  };
  let page = "";
  window.scx = {
    afficher(r) {
      const nouvelle = (r.page.match(/^<div class="page-([a-z]+)"/) || [])[1] || "";
      remplacer("nav", r.nav);
      remplacer("onglets-mobile", r.onglets);
      remplacer("page", r.page, nouvelle !== page);
      page = nouvelle;
      for (const b of document.querySelectorAll("[data-langue]")) {
        b.classList.toggle("bleu", b.dataset.langue === (localStorage.getItem("pref:langue") || "auto"));
      }
    },
  };
  document.addEventListener("click", (ev) => {
    const a = ev.target.closest("[data-page], [data-action], [data-langue]");
    if (!a) return;
    if (a.dataset.langue) {
      // même réglage que l'app Mac (ui/langue.js) : la page se recharge dans la langue choisie
      localStorage.setItem("pref:langue", a.dataset.langue);
      location.reload();
      return;
    }
    if (a.dataset.page) envoyer({ page: a.dataset.page });
    if (a.dataset.action) envoyer({ action: a.dataset.action });
  });
  const pret = () => envoyer({ pret: true });
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", pret); else pret();
})();
