//! La mémoire partagée avec la session Python (`memoire()` d'ios_scrcpy.py) : ~/.config/ios_scrcpy.json, un
//! dictionnaire à plat (« note:UDID », « reglages:UDID », « wda:UDID »…). Une V1 et une V2 lancées tour à tour sur
//! le même iPhone retrouvent ainsi la même note et le même bilan des réglages de ferme.

use serde_json::{Value, json};
use std::path::PathBuf;

pub fn fichier() -> PathBuf {
    let maison = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default();
    PathBuf::from(maison).join(".config").join("ios_scrcpy.json")
}

fn charger() -> Value {
    std::fs::read(fichier()).ok().and_then(|t| serde_json::from_slice(&t).ok()).filter(Value::is_object).unwrap_or(json!({}))
}

/// La valeur rangée sous `cle` (Null si absente).
pub fn lire(cle: &str) -> Value {
    charger()[cle].clone()
}

/// Range `valeur` sous `cle` ; une erreur d'écriture est ignorée, comme dans la V1.
pub fn ecrire(cle: &str, valeur: Value) {
    let mut d = charger();
    d[cle] = valeur;
    let f = fichier();
    if let Some(p) = f.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let _ = std::fs::write(&f, serde_json::to_string_pretty(&d).unwrap_or_default());
}
