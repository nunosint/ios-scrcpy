//! Connectivité de l'iPhone (réseau, cellulaire, VPN, proxy, partage de connexion, batterie, chaleur, stockage),
//! lue dans le processus de WDA (route /wda/scx/etat du fork) : aucune app à ouvrir, rien au premier plan.

use anyhow::{Result, anyhow};
use serde_json::Value;
use std::time::Duration;

/// L'état lu par WDA. Err clair si ce WDA est trop ancien (pas la route du fork).
pub async fn lire(wda: &crate::wda::Wda) -> Result<Value> {
    match wda.appel("GET", "/wda/scx/etat", None, Duration::from_secs(10)).await {
        Ok(v) if v["value"].is_object() => Ok(v["value"].clone()),
        Ok(_) => Err(anyhow!("réponse de WDA inattendue")),
        Err(e) => {
            let t = format!("{e:#}");
            if t.contains("404") || t.to_lowercase().contains("unknown command") || t.contains("Unhandled endpoint") {
                Err(anyhow!("le WDA de cet iPhone est trop ancien pour lire la connectivité : mets la ferme à jour (flèche bleue) : WDA y est remplacé au prochain lancement"))
            } else {
                Err(anyhow!("connectivité : WDA ne répond pas ({t})"))
            }
        }
    }
}
