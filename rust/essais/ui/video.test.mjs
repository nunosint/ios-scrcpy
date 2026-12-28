// Le moteur vidéo de la page de session, face à un décodeur qui ne suit pas (client du 2026-12-26 : 367 images en file).
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";

const page = fs.readFileSync(new URL("../../crates/scx-session/session.html", import.meta.url), "utf8");
const source = page.slice(page.indexOf("function moteurVideo(api) {"), page.indexOf("// Dans le worker : reçoit le canevas"));

async function moteur() {
  const decodeurs = [], dit = [], copies = [];
  class VideoDecoder {
    constructor(o) { Object.assign(this, o, { state: "unconfigured", decodeQueueSize: 0, recus: [] }); decodeurs.push(this); }
    static async isConfigSupported() { return { supported: true }; }
    configure() { this.state = "configured"; }
    decode(c) { this.recus.push(c); this.decodeQueueSize++; }
    sortir() { const c = this.recus.shift(); this.decodeQueueSize--; this.output({ timestamp: c.timestamp, displayWidth: 1216, displayHeight: 2656, close() {}, clone() { return this; } }); }
    close() { this.state = "closed"; }
    async flush() {}
  }
  // le vrai garde node ouvert
  class Canal { constructor() { this.port1 = {}; this.port2 = { postMessage: (data) => setImmediate(() => this.port1.onmessage({ data })) }; } }
  const toile = (width, height) => { const t = { width, height, getContext: (_, o) => ({ fillRect() {}, save() {}, restore() {},
    drawImage: (f) => { if (o?.willReadFrequently) copies.push(f.displayWidth || f.width); },
    getImageData: (x, y, l, h) => ({ data: new Uint8ClampedArray(l * h * 4).fill(200) }) }) }; return t; };
  const ctx = vm.createContext({ VideoDecoder, EncodedVideoChunk: class { constructor(o) { Object.assign(this, o); } }, performance: { now: () => performance.now() + 10000 }, MessageChannel: Canal, setTimeout: (f, ms) => { const t = setTimeout(f, ms); t.unref(); return t; }, clearTimeout,
    setInterval() {}, navigator: { userAgent: "Windows Chrome/159 Edg/159" }, self: {}, atob, Uint8Array });
  vm.runInContext(source + "\nglobalThis.moteurVideo = moteurVideo;", ctx);
  const m = ctx.moteurVideo({ ecran: toile(1, 1), toile, integre: true, apercu: true, ou: "essai", rogner: "auto", envoyer: (x) => dit.push(x) });
  m.config({ codec: "hev1.1.6.L150.B0", description: "AAAA", taille: [1216, 2656] });
  await new Promise((r) => setTimeout(r, 10));
  return { m, decodeurs, dit, copies };
}

test("vidéo : décodeur en retard dès le début, on repart de l'image clef suivante sans figer l'écran", async () => {
  const { m, decodeurs, dit } = await moteur();
  m.video(0, new Uint8Array(1));
  for (let i = 0; i < 40; i++) m.video(1, new Uint8Array(1)); // la file ne se vide jamais
  const lent = decodeurs.at(-1);
  assert.equal(lent.decodeQueueSize, 41, "on continue à décoder en attendant");
  assert.ok(dit.some((x) => x.clef), "image clef réclamée");
  m.video(0, new Uint8Array(1));
  assert.notEqual(decodeurs.at(-1), lent); assert.equal(lent.state, "closed");
  assert.equal(decodeurs.at(-1).decodeQueueSize, 1, "tout ce qui attendait est jeté");
  m.video(1, new Uint8Array(1));
  assert.equal(decodeurs.at(-1).decodeQueueSize, 2, "la suite se décode");
});

test("vidéo : décodeur à l'heure, une image clef ne jette rien", async () => {
  const { m, decodeurs } = await moteur();
  const n = decodeurs.length;
  for (let i = 0; i < 6; i++) m.video(i % 3 ? 1 : 0, new Uint8Array(1));
  assert.equal(decodeurs.length, n); assert.equal(decodeurs.at(-1).decodeQueueSize, 6);
});

test("vidéo : sous Chromium, la mesure ne rapatrie jamais l'image entière", async () => {
  const { m, decodeurs, copies } = await moteur();
  m.video(0, new Uint8Array(1)); decodeurs.at(-1).sortir();
  await new Promise((r) => setTimeout(r, 30));
  assert.ok(copies.length >= 2, "mesurée"); assert.ok(copies.every((l) => l <= 288), copies.join());
});

test("doigt : placé sur l'image, pas sur le noir autour (écran 16/9 dans un cadre d'iPhone long)", () => {
  const debut = page.indexOf("function placeImage("), ctx = vm.createContext({});
  vm.runInContext(page.slice(debut, page.indexOf("function frac(")) + "\nglobalThis.placeImage = placeImage;", ctx);
  const cadre = { left: 10, top: 20, width: 390, height: 844 };
  const p = ctx.placeImage(cadre, 750, 1334);
  assert.deepEqual([p.left, Math.round(p.top), p.width, Math.round(p.height)], [10, 95, 390, 694]);
  const large = ctx.placeImage({ left: 0, top: 0, width: 1000, height: 844 }, 390, 844);
  assert.deepEqual([large.left, large.top, large.width], [305, 0, 390]);
  assert.deepEqual({ ...ctx.placeImage(cadre, 0, 0) }, cadre, "taille pas encore connue : tout le cadre");
});
