// Banc d'essai de l'interface sans navigateur ni Tauri : les scripts de ui/ sont exécutés dans un contexte vm
// de Node, avec un DOM « sans fond » (tout accès rend un objet inerte) et un faux Tauri qui répond aux commandes.
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const ici = path.dirname(fileURLToPath(import.meta.url));
export const UI = path.join(ici, "../../crates/scx-app/ui");
export const DONNEES = path.join(ici, "../donnees");
export const lireUi = (nom) => fs.readFileSync(path.join(UI, nom), "utf8");
export const donnee = (nom) => JSON.parse(fs.readFileSync(path.join(DONNEES, nom), "utf8"));

/// Objet inerte : toute propriété, tout appel, tout « new » le rend lui-même ; vaut 0 dans un calcul, vide dans une boucle.
export function inerte() {
  const p = new Proxy(function () {}, {
    get(_, k) {
      if (k === Symbol.toPrimitive) return () => 0;
      if (k === Symbol.iterator) return function* () {};
      if (k === "then") return undefined; // pas une promesse
      return p;
    },
    apply: () => p,
    construct: () => p,
    set: () => true,
    has: () => true,
  });
  return p;
}

export function stockage(initial = {}) {
  const m = new Map(Object.entries(initial));
  return {
    getItem: (k) => (m.has(k) ? m.get(k) : null),
    setItem: (k, v) => m.set(k, String(v)),
    removeItem: (k) => m.delete(k),
    clear: () => m.clear(),
  };
}

/// Contexte de page : `globaux` s'ajoutent (document, navigator…). Les minuteries ne partent jamais.
export function page(globaux = {}) {
  const ctx = {
    console,
    localStorage: stockage(),
    navigator: { language: "fr-FR" },
    document: inerte(),
    performance,
    setTimeout: () => 0, clearTimeout: () => {}, setInterval: () => 0, clearInterval: () => {},
    requestAnimationFrame: () => 0, cancelAnimationFrame: () => {},
    addEventListener: () => {}, removeEventListener: () => {},
    matchMedia: () => inerte(), getComputedStyle: () => inerte(),
    MutationObserver: class { observe() {} disconnect() {} },
    ResizeObserver: class { observe() {} disconnect() {} },
    IntersectionObserver: class { observe() {} disconnect() {} },
    NodeFilter: { SHOW_ELEMENT: 1, SHOW_TEXT: 4 },
    location: inerte(), history: inerte(), Image: class {}, HTMLElement: class {}, CSS: inerte(),
    devicePixelRatio: 2, innerWidth: 1280, innerHeight: 800, screen: inerte(),
    ...globaux,
  };
  ctx.window = ctx;
  ctx.globalThis = ctx;
  vm.createContext(ctx);
  ctx.executer = (code, nom = "essai.js") => vm.runInContext(code, ctx, { filename: nom });
  return ctx;
}

/// Faux Tauri : `reponses[commande]` (valeur ou fonction(args)) ; les appels sont notés dans `appels`.
export function fauxTauri(reponses = {}) {
  const appels = [];
  return {
    appels,
    core: {
      invoke: async (cmd, args) => {
        appels.push([cmd, args]);
        if (!(cmd in reponses)) throw `commande ${cmd} sans réponse dans l'essai`;
        const r = reponses[cmd];
        return typeof r === "function" ? r(args) : structuredClone(r);
      },
    },
    opener: { openUrl: async () => {} },
    event: { listen: async () => () => {} },
    app: { getVersion: async () => "0.0.0-essai" },
    window: { getCurrentWindow: () => inerte() },
  };
}

/// Toute l'interface (comme index.html) : langue-en.js, langue.js, tutoriels.js, icones.js, app.js.
export async function app({ langue = "fr", tauri = fauxTauri(), stock = {} } = {}) {
  const ctx = page({ localStorage: stockage({ "pref:langue": langue, ...stock }), __TAURI__: tauri });
  for (const f of ["langue-en.js", "langue.js", "tutoriels.js", "icones.js", "app.js"]) ctx.executer(lireUi(f), f);
  // laisse finir le démarrage (lectures de la ferme, premier rendu)
  for (let i = 0; i < 20; i++) await new Promise((r) => setImmediate(r));
  return ctx;
}
