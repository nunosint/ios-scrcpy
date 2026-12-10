# isideload (copie locale)

Copie d'isideload 0.6.0 (https://github.com/nab138/isideload, licence MIT, voir LICENSE).
Seul changement : `AnisetteData::new` (src/anisette/mod.rs), pour fournir des données d'appareil produites
par macOS sans passer par un serveur anisette tiers.
- `DeveloperSession::jeton_et_adsid` (src/dev/developer_session.rs), pour garder la session dans le trousseau.
