//! Les réglages de ferme (`/preparer`, `preparer_iphone` de la V1) : ce qui gêne quand les iPhones sont côte à côte.
//! Chaque étape est un libellé de Réglages, en français ou en anglais, touché par l'arbre des éléments de WDA.

use crate::memoire;
use crate::wda::Wda;
use anyhow::{Result, bail};
use serde_json::{Map, Value, json};
use std::time::Duration;

/// (nom du réglage, étapes) ; une étape = les libellés possibles (français, anglais). AirDrop surtout : sans ça,
/// chaque iPhone voit ses voisins et les fenêtres s'enchaînent.
pub const REGLAGES_FERME: &[(&str, &[&[&str]])] = &[
    ("AirDrop coupé", &[&["Général", "General"], &["AirDrop"], &["Réception désactivée", "Receiving Off"]]),
    (
        "Verrouillage auto : jamais",
        &[&["Luminosité et affichage", "Display & Brightness"], &["Verrouillage automatique", "Auto-Lock"], &["Jamais", "Never"]],
    ),
];

/// Tous les éléments de l'arbre, dans l'ordre (parent avant ses enfants).
pub fn elements(noeud: &Value) -> Vec<&Value> {
    let mut l = vec![noeud];
    if let Some(enfants) = noeud["children"].as_array() {
        for e in enfants {
            l.extend(elements(e));
        }
    }
    l
}

/// Le centre (en points) de l'élément `libelles` dans la partie utile de l'écran (le haut et le bas sont occupés
/// par le titre et la barre de recherche), comme la V1.
pub fn trouver_libelle(arbre: &Value, libelles: &[&str], hauteur: f64) -> Option<(f64, f64)> {
    elements(arbre).into_iter().find_map(|e| {
        let label = e["label"].as_str()?;
        let r = &e["rect"];
        let h = r["height"].as_f64().filter(|h| *h != 0.0)?;
        let (x, y, l) = (r["x"].as_f64().unwrap_or(0.0), r["y"].as_f64().unwrap_or(0.0), r["width"].as_f64().unwrap_or(0.0));
        let centre = y + h / 2.0;
        (libelles.contains(&label) && hauteur * 0.1 < centre && centre < hauteur * 0.82).then_some((x + l / 2.0, centre))
    })
}

/// Touche l'élément qui porte ce libellé, en faisant défiler Réglages tant qu'il est hors de l'écran. Par l'arbre et
/// non par une recherche WDA : celle-ci attend que l'écran soit calme et dépassait 30 s sur Réglages.
pub async fn toucher_libelle(wda: &Wda, libelles: &[&str]) -> Result<()> {
    if wda.taille().is_none() {
        wda.preparer().await?;
    }
    let (l, h) = wda.taille().unwrap_or((390.0, 844.0));
    for _ in 0..8 {
        if let Some(p) = trouver_libelle(&wda.arbre(30).await?, libelles, h) {
            wda.geste(&[p], 60).await?;
            tokio::time::sleep(Duration::from_secs(1)).await;
            return Ok(());
        }
        // lentement : un glissé vif sautait par-dessus le libellé
        wda.geste(&[(l / 2.0, h * 0.7), (l / 2.0, h * 0.4)], 900).await?;
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    bail!("« {} » introuvable", libelles[0])
}

/// Passe les réglages de ferme en revue ; rend ce qui a marché ou non (dans l'ordre), et le garde pour cet iPhone
/// dans la mémoire de la V1 (« reglages:UDID »).
pub async fn preparer_iphone(wda: &Wda, udid: &str) -> Vec<(String, String)> {
    let mut bilan = Vec::new();
    for (nom, etapes) in REGLAGES_FERME {
        let r: Result<()> = async {
            // fermée d'abord : Réglages rouvre sinon sur la dernière page vue
            wda.session("POST", "/wda/apps/terminate", Some(&json!({"bundleId": "com.apple.Preferences"}))).await?;
            wda.lancer_app("com.apple.Preferences").await?;
            tokio::time::sleep(Duration::from_millis(1500)).await;
            for libelles in *etapes {
                toucher_libelle(wda, libelles).await?;
            }
            Ok(())
        }
        .await;
        bilan.push((nom.to_string(), match r {
            Ok(()) => "fait".to_owned(),
            Err(e) => format!("échec : {e:#}"),
        }));
    }
    if let Err(e) = wda.bouton("accueil").await {
        crate::session::journal(&format!("réglages de ferme : retour à l'accueil impossible ({e:#})"));
    }
    let date = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
    memoire::ecrire(&format!("reglages:{udid}"), json!({"date": date, "bilan": en_objet(&bilan)}));
    bilan
}

fn en_objet(bilan: &[(String, String)]) -> Value {
    Value::Object(bilan.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<Map<String, Value>>())
}

/// La réponse de /preparer, la même que la V1 : {ok, bilan, message « nom : résultat · … »}.
pub fn reponse(bilan: &[(String, String)]) -> Value {
    let message = bilan.iter().map(|(n, r)| format!("{n} : {r}")).collect::<Vec<_>>().join(" · ");
    json!({"ok": true, "bilan": en_objet(bilan), "message": message})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arbre() -> Value {
        json!({"type": "Application", "label": "Réglages", "rect": {"x": 0, "y": 0, "width": 390, "height": 844}, "children": [
            {"type": "NavigationBar", "label": "Général", "rect": {"x": 0, "y": 40, "width": 390, "height": 44}},
            {"type": "Table", "rect": {"x": 0, "y": 90, "width": 390, "height": 700}, "children": [
                {"type": "Cell", "label": "AirDrop", "rect": {"x": 0, "y": 300, "width": 390, "height": 44}},
                {"type": "Cell", "label": "Jamais", "rect": {"x": 0, "y": 760, "width": 390, "height": 44}},
                {"type": "Cell", "label": "Never", "rect": {"x": 0, "y": 500, "width": 390, "height": 0}},
            ]},
        ]})
    }

    #[test]
    fn libelle_dans_la_partie_utile_de_l_ecran() {
        let a = arbre();
        assert_eq!(elements(&a).len(), 6);
        assert_eq!(trouver_libelle(&a, &["AirDrop"], 844.0), Some((195.0, 322.0)));
        // le titre de la barre (haut de l'écran) n'est pas pris pour la ligne « Général »
        assert_eq!(trouver_libelle(&a, &["Général", "General"], 844.0), None);
        // trop bas (sous 82 %) : il faudra faire défiler ; sans hauteur : ignoré
        assert_eq!(trouver_libelle(&a, &["Jamais", "Never"], 844.0), None);
        assert_eq!(trouver_libelle(&a, &["Jamais"], 1000.0), Some((195.0, 782.0)));
    }

    #[test]
    fn reponse_comme_la_v1() {
        let bilan = vec![("AirDrop coupé".to_owned(), "fait".to_owned()), ("Verrouillage auto : jamais".to_owned(), "échec : « Jamais » introuvable".to_owned())];
        let r = reponse(&bilan);
        assert_eq!(r["message"], "AirDrop coupé : fait · Verrouillage auto : jamais : échec : « Jamais » introuvable");
        assert_eq!(r["bilan"]["AirDrop coupé"], "fait");
        assert_eq!(r["ok"], true);
        assert_eq!(REGLAGES_FERME.len(), 2);
    }
}
