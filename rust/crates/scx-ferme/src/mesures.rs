//! Relevé par USB de chaque iPhone branché, toutes les minutes : modèle, iOS, batterie, charge, température,
//! santé de la batterie, cycles. Lu par lockdown et le registre de batterie : ni WDA ni la session ne sont touchés.

use crate::Chef;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

const PAS: Duration = Duration::from_secs(60);

pub async fn boucle(chef: Arc<Chef>) {
    tokio::time::sleep(Duration::from_secs(3)).await;
    while !chef.arrete() {
        if let Ok(Ok(branches)) = tokio::time::timeout(Duration::from_secs(5), scx_device::lister()).await {
            let tels: Vec<_> = chef.telephones.lock().unwrap().clone();
            for iphone in branches {
                let Some(t) = tels.iter().find(|t| t.cle == crate::cle_de(&iphone.udid)) else { continue };
                let infos = tokio::time::timeout(Duration::from_secs(8), iphone.infos()).await.ok().and_then(|r| r.ok());
                let batterie = tokio::time::timeout(Duration::from_secs(8), iphone.batterie()).await.ok().and_then(|r| r.ok());
                // Nom donné sur l'iPhone (Réglages > Général > Informations) : la ferme le reprend tant que
                // l'iPhone porte encore le nom donné à son arrivée (« iPhone 30001E »), jamais s'il a été renommé
                // dans l'app.
                let nom_iphone = infos.as_ref().map(|i| i.nom.trim().to_owned()).unwrap_or_default();
                let defaut = format!("iPhone {}", &t.cle[t.cle.len().saturating_sub(6)..]);
                if !nom_iphone.is_empty() && nom_iphone != "iPhone" && t.nom() == defaut && nom_iphone != defaut {
                    if let Err(e) = chef.renommer(t, &nom_iphone).await {
                        chef.noter(&t.nom(), &format!("nom de l'iPhone « {nom_iphone} » non repris : {e:#}"), "");
                    }
                }
                let mut m = t.mesures.lock().unwrap();
                if let Some(i) = infos {
                    m["modele"] = json!(i.modele);
                    m["ios"] = json!(i.ios);
                    m["nom_iphone"] = json!(i.nom);
                }
                if let Some(b) = batterie {
                    m["batterie"] = json!(b.pourcent);
                    m["sante"] = json!(b.sante);
                    m["temperature"] = json!(b.temperature.map(|t| (t * 10.0).round() / 10.0));
                    m["cycles"] = json!(b.cycles);
                    m["en_charge"] = json!(b.en_charge);
                }
                m["heure"] = json!(crate::maintenant_texte());
            }
        }
        tokio::time::sleep(PAS).await;
    }
}
