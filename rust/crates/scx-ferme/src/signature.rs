//! iPhones de la ferme absents du profil de WDA : on les inscrit au compte Apple, on suit leur traitement
//! (jusqu'à 72 h), puis on re-signe WDA avec un nouveau profil qui les contient. Pendant ce temps, l'iPhone
//! attend (« attend Apple ») au lieu d'échouer en boucle. Sans compte Apple configuré, rien ne change : la
//! session dit elle-même que l'iPhone n'est pas signé.

use crate::{Chef, cle_de};
use anyhow::{Result, anyhow, bail};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use serde_json::json;
use std::time::{Duration, Instant};

const RONDE: Duration = Duration::from_secs(60);
const PAS_APPLE: Duration = Duration::from_secs(60);

static SUIVIS: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn couverts(chef: &Chef) -> Option<HashSet<String>> {
    match scx_signature::iphones_du_profil_ipa(&chef.reglages.ipa_wda) {
        Ok(l) => Some(cles_du_profil(&l)),
        // WDA livré sans signature (version téléchargée) : aucun iPhone couvert, tous à inscrire puis signer
        Err(e) if e.to_string().starts_with("pas de profil dans") => Some(HashSet::new()),
        Err(_) => None,
    }
}

/// Les UDID d'un profil en clés de la ferme (sans tirets, en majuscules).
pub(crate) fn cles_du_profil(udids: &[String]) -> HashSet<String> {
    udids.iter().map(|u| cle_de(u)).collect()
}

/// Les iPhones de la ferme (par clé) que le profil de WDA ne couvre pas.
pub(crate) fn hors_profil<'a>(cles: impl IntoIterator<Item = &'a str>, couverts: &HashSet<String>) -> HashSet<String> {
    cles.into_iter().filter(|c| !couverts.contains(*c)).map(str::to_owned).collect()
}

/// Une ronde : chaque iPhone absent du profil est mis en attente et suivi (une fois).
pub async fn examiner(chef: &Arc<Chef>) {
    let Some(couverts) = couverts(chef) else { return };
    if scx_apple::Config::lire().is_err() || !scx_apple::dossier_signature().join("cle.pem").exists() {
        return;
    }
    let tels: Vec<_> = chef.telephones.lock().unwrap().clone();
    let absents = hors_profil(tels.iter().map(|t| t.cle.as_str()), &couverts);
    for t in tels {
        if !absents.contains(&t.cle) {
            chef.attente_apple.lock().unwrap().remove(&t.cle);
            continue;
        }
        let nouveau = SUIVIS.lock().unwrap().get_or_insert_with(HashSet::new).insert(t.cle.clone());
        if !nouveau {
            // déjà suivi (retiré puis rebranché pendant l'attente) : qu'il reste « attend Apple »
            chef.attente_apple.lock().unwrap().entry(t.cle.clone()).or_insert_with(
                || json!({"texte": "inscription chez Apple en cours", "etape": "traitement", "nom": t.nom(), "udid": t.udid}),
            );
            continue;
        }
        chef.attente_apple.lock().unwrap().insert(
            t.cle.clone(),
            json!({"texte": "pas dans le profil de WDA : inscription chez Apple", "etape": "inscription", "nom": t.nom(), "udid": t.udid}),
        );
        let (chef, nom, udid, cle) = (chef.clone(), t.nom(), t.udid.clone(), t.cle.clone());
        tokio::spawn(async move {
            if let Err(e) = suivre(&chef, &nom, &udid, &cle).await {
                chef.noter(&nom, &format!("signature impossible : {e:#}"), "nouvel essai dans 1 min");
                if let Some(v) = chef.attente_apple.lock().unwrap().get_mut(&cle) {
                    v["texte"] = json!(format!("signature impossible : {e:#}"));
                    v["erreur"] = json!(true);
                }
            }
            SUIVIS.lock().unwrap().get_or_insert_with(HashSet::new).remove(&cle);
        });
    }
}

pub async fn boucle(chef: Arc<Chef>) {
    while !chef.arrete() {
        tokio::time::sleep(RONDE).await;
        examiner(&chef).await;
    }
}

async fn suivre(chef: &Arc<Chef>, nom: &str, udid: &str, cle: &str) -> Result<()> {
    // Où on en est, pour l'app : étape, état Apple, dernière vérification et la suivante (secondes UNIX).
    let attente = |texte: String, etape: &str, etat: &str| {
        let maintenant = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        let mut a = chef.attente_apple.lock().unwrap();
        let v = a.entry(cle.to_owned()).or_insert_with(|| json!({"nom": nom, "udid": udid}));
        v["texte"] = json!(texte);
        v["etape"] = json!(etape);
        v["etat_apple"] = json!(etat);
        v["verifie"] = json!(maintenant);
        v["prochain"] = json!(maintenant + PAS_APPLE.as_secs());
        v["erreur"] = json!(false);
    };
    let apple = scx_apple::Apple::depuis_config()?;
    let mut appareil = apple.inscrire(udid, nom).await?;
    chef.noter(nom, &format!("inscrit au compte Apple : {}", appareil.etat), "");
    if !chef.histoire_contient(cle, "inscrit chez Apple") {
        chef.histoire(cle, udid, nom, "inscrit chez Apple");
    }
    if let Some(v) = chef.attente_apple.lock().unwrap().get_mut(cle) {
        v["inscrit"] = json!(appareil.ajoute);
    }
    let debut = Instant::now();
    while appareil.etat != "ENABLED" {
        if appareil.etat == "DISABLED" {
            bail!("désactivé dans le compte Apple : réactive-le sur developer.apple.com");
        }
        let minutes = debut.elapsed().as_secs() / 60;
        attente(format!("Apple traite l'iPhone ({minutes} min ; ça peut prendre jusqu'à 72 h, rien à faire)"), "traitement", &appareil.etat);
        tokio::time::sleep(PAS_APPLE).await;
        if chef.arrete() {
            return Ok(());
        }
        if !chef.telephones.lock().unwrap().iter().any(|t| t.cle == cle) {
            chef.attente_apple.lock().unwrap().remove(cle); // retiré de la ferme : plus rien à suivre
            return Ok(());
        }
        appareil = apple.appareil(udid).await?.ok_or_else(|| anyhow!("plus inscrit au compte Apple"))?;
    }
    chef.noter(nom, "activé par Apple", "re-signature de WDA");
    chef.histoire(cle, udid, nom, "activé par Apple");
    let _verrou = chef.verrou_signature.lock().await;
    // Une autre signature l'a peut-être déjà couvert.
    if !couverts(chef).is_some_and(|c| c.contains(cle)) {
        attente("re-signature de WDA avec un nouveau profil".into(), "signature", "ENABLED");
        let (profil, n) = apple.refaire_profil_wda().await?;
        let ipa = chef.reglages.ipa_wda.clone();
        let signee = tokio::task::spawn_blocking(move || -> Result<()> {
            let dossier = scx_apple::dossier_signature();
            let identite = scx_signature::Identite::charger(&dossier)?;
            let profil = std::fs::read(dossier.join("wda.mobileprovision"))?;
            let provisoire = ipa.with_extension("ipa.nouveau");
            scx_signature::signer_ipa(&ipa, &provisoire, &identite, &profil)?;
            let _ = std::fs::copy(&ipa, ipa.with_extension("ipa.avant"));
            std::fs::rename(&provisoire, &ipa)?;
            Ok(())
        })
        .await?;
        signee?;
        chef.noter(nom, &format!("WDA re-signé : profil « {} », {n} iPhones", profil.nom), "");
    }
    chef.histoire(cle, udid, nom, "WDA re-signé avec cet iPhone");
    // Tous ceux que le nouveau profil couvre peuvent démarrer.
    if let Some(c) = couverts(chef) {
        chef.attente_apple.lock().unwrap().retain(|k, _| !c.contains(k));
    }
    Ok(())
}
