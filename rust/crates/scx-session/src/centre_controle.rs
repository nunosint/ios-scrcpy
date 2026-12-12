//! TRACE DE RECHERCHE, gardée de côté : n'est plus branchée à l'app (op « centre_controle » de la session, pour essais).
//! Bilan des essais du 12/12/2026 sur un 17 Pro (iOS 27.2.1) : la lecture marche (identifiants stables, valeurs
//! « Oui »/« Non »), la bascule est instable : verrouillé, iOS demande Face ID ; déverrouillé, les rectangles de
//! l'arbre sont décalés (toucher à côté = module déplié, menu Wi-Fi ouvert) ; lire l'arbre du Centre de contrôle
//! plusieurs fois de suite fait tomber WDA ; et tout dépend de WDA (rien dans les modes QuickTime/CoreDevice).
//! Remplacé par les Raccourcis lancés par CoreDevice (voir reseau.rs).
//!
//! Connectivité de l'iPhone par le Centre de contrôle, lu et touché par WDA : mode avion, Wi-Fi, données
//! cellulaires, Bluetooth, partage de connexion, VPN. Les boutons du module « Connectivité » ont des identifiants
//! stables, quelle que soit la langue (airplane-button, wifi-button…). La barre d'état du Centre de contrôle donne
//! les opérateurs, le Wi-Fi et la présence du VPN.
//! Limites d'iOS : le Wi-Fi et le Bluetooth du Centre de contrôle se déconnectent sans s'éteindre (jusqu'au
//! lendemain) ; le VPN ne s'allume que s'il en existe un (app ou profil) ; le mode avion coupe aussi le Wi-Fi.

use crate::doigt::{Doigt, Ordre};
use crate::wda::Wda;
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::time::Duration;

/// Profondeur d'arbre suffisante pour le module Connectivité (il est vers 17) : plus profond, la lecture du
/// Centre de contrôle est lente et fait parfois tomber WDA
const PROFONDEUR: u32 = 20;

/// Un élément par son identifiant d'accessibilité (rien s'il n'est pas affiché)
async fn element(wda: &Wda, id: &str) -> Option<String> {
    let r = wda.session("POST", "/elements", Some(&json!({"using": "accessibility id", "value": id}))).await.ok()?;
    let e = r["value"].as_array()?.first()?;
    e["ELEMENT"].as_str().or_else(|| e["element-6066-11e4-a52e-4f735466cecf"].as_str()).map(str::to_owned)
}

/// (clé de l'app, identifiant du bouton, nom affiché)
pub const BOUTONS: [(&str, &str, &str); 6] = [
    ("avion", "airplane-button", "Mode avion"),
    ("wifi", "wifi-button", "Wi-Fi"),
    ("cellulaire", "cellular-button", "Données cellulaires"),
    ("bluetooth", "bluetooth-button", "Bluetooth"),
    ("partage", "hotspot-button", "Partage de connexion"),
    ("vpn", "vpn-button", "VPN"),
];

fn chercher<'a>(e: &'a Value, nom: &str) -> Option<&'a Value> {
    if e["name"].as_str() == Some(nom) || e["rawIdentifier"].as_str() == Some(nom) {
        return Some(e);
    }
    e["children"].as_array()?.iter().find_map(|c| chercher(c, nom))
}

/// Allumé : la valeur du bouton vaut 1 (ou « on »), ou il est sélectionné
fn allume(e: &Value) -> Option<bool> {
    let v = match &e["value"] {
        Value::String(s) => Some(matches!(s.to_lowercase().as_str(), "1" | "true" | "on" | "yes" | "oui" | "activé" | "activée")),
        Value::Number(n) => Some(n.as_i64() == Some(1)),
        Value::Bool(b) => Some(*b),
        _ => None,
    };
    v.or_else(|| e["isSelected"].as_bool().or_else(|| e["selected"].as_bool()))
}

fn textes_barre(e: &Value, dans_barre: bool, sortie: &mut Vec<String>) {
    let barre = dans_barre || e["type"].as_str() == Some("StatusBar") || e["type"].as_str() == Some("XCUIElementTypeStatusBar");
    if barre {
        if let Some(t) = ["label", "name"].iter().find_map(|k| e[*k].as_str().filter(|s| !s.is_empty())) {
            if !sortie.iter().any(|x| x == t) {
                sortie.push(t.to_owned());
            }
        }
    }
    if let Some(enfants) = e["children"].as_array() {
        for c in enfants {
            textes_barre(c, barre, sortie);
        }
    }
}

/// iPhone à bouton home (SE, 8…) : écran de 667 ou 736 points de haut ; le Centre de contrôle y monte du bas
fn a_bouton_home(wda: &Wda) -> bool {
    wda.taille().is_some_and(|(_, h)| h <= 740.0)
}

fn ouvert(a: &Value) -> bool {
    chercher(a, "airplane-button").is_some()
}

/// Replie le module déplié (ou un menu ouvert dedans) : touchers en haut de l'écran, au milieu
async fn replier(wda: &Wda, d: &Doigt, mut a: Value) -> Result<Value> {
    for _ in 0..2 {
        if !deplie(&a) {
            break;
        }
        toucher(wda, d, wda.taille().map_or(200.0, |t| t.0 / 2.0), wda.taille().map_or(30.0, |t| t.1 * 0.035)).await?;
        tokio::time::sleep(Duration::from_millis(700)).await;
        a = wda.arbre(PROFONDEUR).await?;
    }
    Ok(a)
}

/// Le Centre de contrôle ouvert, replié, et immobile : la position des boutons ne bouge plus entre deux lectures
/// (un toucher pendant l'animation tombe à côté et déplie le module)
async fn ouvrir(wda: &Wda, d: &Doigt) -> Result<Value> {
    let a = ouvrir_brut(wda, d).await?;
    let mut a = replier(wda, d, a).await?;
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(400)).await;
        let b = wda.arbre(PROFONDEUR).await?;
        let pos = |x: &Value| chercher(x, "airplane-button").map(|e| e["rect"].clone());
        let stable = pos(&a) == pos(&b) && pos(&b).is_some();
        a = b;
        if stable {
            return Ok(a);
        }
    }
    Ok(a)
}

async fn ouvrir_brut(wda: &Wda, d: &Doigt) -> Result<Value> {
    let a = wda.arbre(PROFONDEUR).await?;
    if ouvert(&a) {
        return Ok(a);
    }
    // écran éteint : le premier glissé ne fait que le rallumer, on recommence
    for _ in 0..2 {
        if a_bouton_home(wda) {
            glisser(d, (0.5, 0.999), (0.5, 0.42)).await;
        } else {
            glisser(d, (0.88, 0.002), (0.88, 0.6)).await;
        }
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let a = wda.arbre(PROFONDEUR).await?;
            if ouvert(&a) {
                return Ok(a);
            }
        }
    }
    bail!("le Centre de contrôle ne s'est pas ouvert (iPhone verrouillé ?)")
}

/// Glissé du doigt HID en étapes (le Centre de contrôle ignore un glissé trop vif depuis le bord)
async fn glisser(d: &Doigt, de: (f64, f64), a: (f64, f64)) {
    let _ = d.envoyer(Ordre::Poser(de.0, de.1));
    for i in 1..=4 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let f = i as f64 / 4.0;
        let _ = d.envoyer(Ordre::Bouger(de.0 + (a.0 - de.0) * f, de.1 + (a.1 - de.1) * f));
    }
    let _ = d.envoyer(Ordre::Lever(Some(a)));
}

/// Toucher bref du doigt HID, en points de l'écran (un toucher de WDA, plus long, déplie parfois le module)
async fn toucher(wda: &Wda, d: &Doigt, x: f64, y: f64) -> Result<()> {
    let (l, h) = wda.taille().ok_or_else(|| anyhow!("taille de l'écran inconnue"))?;
    d.envoyer(Ordre::Poser(x / l, y / h))?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    d.envoyer(Ordre::Lever(Some((x / l, y / h))))?;
    Ok(())
}

/// Le module Connectivité déplié (un appui long l'agrandit) : un toucher en haut de l'écran le replie
fn deplie(a: &Value) -> bool {
    fn texte(e: &Value, t: &str) -> bool {
        (e["type"].as_str() == Some("StaticText") && e["label"].as_str() == Some(t))
            || e["children"].as_array().is_some_and(|c| c.iter().any(|x| texte(x, t)))
    }
    texte(a, "Mode Avion") || texte(a, "Airplane Mode")
}

/// Referme le Centre de contrôle sans changer d'app : un toucher dans la zone vide (en bas sur Face ID, en haut
/// sur un iPhone à bouton home), vérifié ; à défaut un glissé
async fn fermer(wda: &Wda, d: &Doigt) {
    let (l, h) = wda.taille().unwrap_or((400.0, 870.0));
    let y = if a_bouton_home(wda) { h * 0.03 } else { h * 0.965 };
    for essai in 0..3 {
        if let Ok(a) = wda.arbre(PROFONDEUR).await {
            if !ouvert(&a) {
                return;
            }
            if deplie(&a) {
                let _ = replier(wda, d, a).await;
            }
        }
        if essai < 2 {
            let _ = toucher(wda, d, l / 2.0, y).await;
        } else if a_bouton_home(wda) {
            glisser(d, (0.5, 0.06), (0.5, 0.9)).await;
        } else {
            glisser(d, (0.5, 0.999), (0.5, 0.45)).await;
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
}

fn lire(a: &Value) -> Value {
    let mut boutons = serde_json::Map::new();
    for (cle, id, nom) in BOUTONS {
        if let Some(e) = chercher(a, id) {
            boutons.insert(cle.into(), json!({"nom": nom, "allume": allume(e), "valeur": e["value"], "actif": e["isEnabled"]}));
        }
    }
    let mut barre = Vec::new();
    textes_barre(a, false, &mut barre);
    json!({"boutons": boutons, "barre": barre})
}

/// État de la connectivité (le Centre de contrôle est ouvert puis refermé)
pub async fn etat(wda: &Wda, d: &Doigt) -> Result<Value> {
    let a = ouvrir(wda, d).await?;
    let r = lire(&a);
    fermer(wda, d).await;
    Ok(r)
}

/// Met un bouton dans l'état voulu (`voulu` absent : l'inverse de l'état actuel). Rend l'état relu après.
pub async fn regler(wda: &Wda, d: &Doigt, cle: &str, voulu: Option<bool>) -> Result<Value> {
    let (_, id, nom) = BOUTONS.iter().find(|b| b.0 == cle).ok_or_else(|| anyhow!("réglage inconnu : {cle}"))?;
    let a = ouvrir(wda, d).await?;
    let e = chercher(&a, id).ok_or_else(|| anyhow!("{nom} absent du Centre de contrôle"))?;
    let avant = allume(e);
    if voulu.is_none() || voulu != avant {
        let r = &e["rect"];
        let (x, y, l, h) = (r["x"].as_f64().unwrap_or(0.0), r["y"].as_f64().unwrap_or(0.0), r["width"].as_f64().unwrap_or(0.0), r["height"].as_f64().unwrap_or(0.0));
        if l <= 0.0 || h <= 0.0 {
            bail!("{nom} : position inconnue");
        }
        // clic de WDA sur l'élément même : XCTest vise son vrai point ; le rectangle de l'arbre est décalé quand
        // l'iPhone est déverrouillé (le Centre de contrôle n'y est pas au même endroit)
        match element(wda, id).await {
            Some(el) => {
                wda.session("POST", &format!("/element/{el}/click"), Some(&json!({}))).await?;
            }
            None => toucher(wda, d, x + l / 2.0, y + h / 2.0).await?,
        }
        tokio::time::sleep(Duration::from_millis(1200)).await;
    }
    // verrouillé, iOS demande Face ID ou le code pour la plupart de ces boutons
    let verrouille = chercher(&a, "proud-lock").is_some();
    // relu sur un Centre de contrôle refermé puis rouvert : la vue d'après un toucher peut être dépliée ou animée
    fermer(wda, d).await;
    let apres = etat(wda, d).await?;
    Ok(json!({"avant": avant, "etat": apres, "verrouille": verrouille}))
}

#[cfg(test)]
mod essais {
    use serde_json::json;

    #[test]
    fn lecture_des_boutons() {
        let a = json!({"type": "Application", "children": [
            {"type": "StatusBar", "children": [{"type": "StaticText", "label": "Free"}, {"type": "StaticText", "label": "VPN"}]},
            {"type": "Other", "name": "airplane-button", "value": "0", "rect": {"x": 52, "y": 168, "width": 57, "height": 57}},
            {"type": "Other", "name": "wifi-button", "value": "1"}]});
        let r = super::lire(&a);
        assert_eq!(r["boutons"]["avion"]["allume"], json!(false));
        assert_eq!(r["boutons"]["wifi"]["allume"], json!(true));
        assert_eq!(r["barre"], json!(["Free", "VPN"]));
    }
}
