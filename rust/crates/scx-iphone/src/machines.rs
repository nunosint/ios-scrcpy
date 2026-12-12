//! Les fermes qui ont piloté cet iPhone : notées par l'app à chaque lancement par XCTest (la ferme transmet son
//! nom et sa version au runner : SCX_MACHINE, SCX_VERSION), gardées dans les Documents de l'app.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Nom montré pour une ferme d'avant SCX_MACHINE (elle ne dit pas son nom).
pub const SANS_NOM: &str = "Ferme ios-scrcpy";
/// Au plus autant de machines gardées (les plus récentes).
const GARDEES: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub nom: String,
    #[serde(default)]
    pub version: String,
    /// premier et dernier pilotage (secondes Unix)
    pub premiere: u64,
    pub derniere: u64,
}

/// Note un pilotage par cette machine : la met à jour (ou l'ajoute), la plus récente d'abord.
pub fn noter(liste: &mut Vec<Machine>, nom: Option<&str>, version: Option<&str>, maintenant: u64) {
    let nom = nom.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(SANS_NOM);
    match liste.iter_mut().find(|m| m.nom == nom) {
        Some(m) => {
            m.derniere = maintenant;
            if let Some(v) = version.filter(|v| !v.is_empty()) {
                m.version = v.to_string();
            }
        }
        None => liste.push(Machine { nom: nom.to_string(), version: version.unwrap_or_default().to_string(), premiere: maintenant, derniere: maintenant }),
    }
    liste.sort_by(|a, b| b.derniere.cmp(&a.derniere).then_with(|| a.nom.cmp(&b.nom)));
    liste.truncate(GARDEES);
}

/// Liste gardée (vide si le fichier manque ou est illisible).
pub fn lire(fichier: &Path) -> Vec<Machine> {
    std::fs::read(fichier).ok().and_then(|o| serde_json::from_slice(&o).ok()).unwrap_or_default()
}

/// Écrit la liste (fichier temporaire puis renommage : jamais à moitié écrite).
pub fn ecrire(fichier: &Path, liste: &[Machine]) -> std::io::Result<()> {
    if let Some(d) = fichier.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = fichier.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(liste)?)?;
    std::fs::rename(tmp, fichier)
}

/// Le fichier dans les Documents de l'app (son dossier « maison » sur iOS).
pub fn fichier() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(|h| Path::new(&h).join("Documents/scx-machines.json"))
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn noter_met_a_jour_et_trie() {
        let mut l = Vec::new();
        noter(&mut l, Some("serveur1"), Some("2.1.6"), 100);
        noter(&mut l, Some("serveur2"), None, 200);
        noter(&mut l, Some("serveur1"), Some("2.1.7"), 300);
        assert_eq!(l.iter().map(|m| m.nom.as_str()).collect::<Vec<_>>(), ["serveur1", "serveur2"]);
        assert_eq!((l[0].premiere, l[0].derniere, l[0].version.as_str()), (100, 300, "2.1.7"));
        noter(&mut l, Some("serveur2"), Some(""), 400);
        assert_eq!(l[0].version, "", "une version vide n'efface rien mais n'invente rien");
        noter(&mut l, None, None, 500);
        noter(&mut l, Some("  "), None, 600);
        assert_eq!(l[0].nom, SANS_NOM);
        assert_eq!(l.iter().filter(|m| m.nom == SANS_NOM).count(), 1);
        for i in 0..20 {
            noter(&mut l, Some(&format!("m{i}")), None, 1000 + i);
        }
        assert_eq!(l.len(), GARDEES);
        assert_eq!(l[0].nom, "m19");
    }

    #[test]
    fn fichier_lu_et_ecrit() {
        let d = std::env::temp_dir().join(format!("scx-iphone-essai-{}", std::process::id()));
        let f = d.join("Documents/scx-machines.json");
        assert!(lire(&f).is_empty());
        let mut l = Vec::new();
        noter(&mut l, Some("serveur1"), Some("2.1.7"), 42);
        ecrire(&f, &l).unwrap();
        assert_eq!(lire(&f), l);
        std::fs::write(&f, "pas du json").unwrap();
        assert!(lire(&f).is_empty(), "illisible : liste vide, pas de panique");
        std::fs::remove_dir_all(d).unwrap();
    }
}
