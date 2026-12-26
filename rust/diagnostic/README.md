# Aide à distance

L'app demande au lancement si la personne accepte que ses journaux soient envoyés au développeur. **Sans accord, rien
ne sort de l'ordinateur.** L'accord se retire dans Paramètres › Général : l'envoi s'arrête et le serveur efface tout.

- `serveur.js` : le service de passage (Cloudflare Worker et base D1). Il ne garde que des envois **chiffrés**, qu'il ne peut
  pas lire, 14 jours au plus.
- `diag.mjs` : l'outil du développeur, seul à avoir les clés privées (`~/.config/scx-diagnostic/cles.json`).
- `chiffre.pub`, `ordres.pub` : les clés publiques livrées dans l'app.
- Côté app : `crates/scx-app/src/aide.rs` : ce qui est retiré des journaux avant l'envoi, et la liste fermée de ce
  que le développeur peut demander. Pas d'image d'écran, pas de fichier, pas de commande libre.
