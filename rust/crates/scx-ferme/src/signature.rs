//! iPhones de la ferme absents du profil de WDA : on les inscrit au compte Apple, on suit leur traitement
//! (jusqu'à 72 h), puis on re-signe WDA avec un nouveau profil qui les contient. Pendant ce temps, l'iPhone
//! attend (« attend Apple ») au lieu d'échouer en boucle. Sans compte Apple configuré, rien ne change : la
//! session dit elle-même que l'iPhone n'est pas signé.

use crate::{Chef, cle_de};
use anyhow::{Result, anyhow, bail};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const RONDE: Duration = Duration::from_secs(60);
const PAS_APPLE: Duration = Duration::from_secs(60);

static SUIVIS: Mutex<Option<HashSet<String>>> = Mutex::new(None);
/// iPhones déjà inscrits au compte Apple (clé → date d'inscription, unix), relus toutes les 5 min : un iPhone
/// inscrit depuis une autre machine (signé sur le Mac puis branché ici) est « en cours », pas « à signer ».
static INSCRITS: Mutex<Option<(Instant, std::collections::HashMap<String, u64>)>> = Mutex::new(None);

async fn inscrits_chez_apple() -> std::collections::HashMap<String, u64> {
    if let Some((quand, l)) = INSCRITS.lock().unwrap().as_ref()
        && quand.elapsed() < Duration::from_secs(300)
    {
        return l.clone();
    }
    let lu = async {
        let apple = scx_apple::Apple::depuis_config()?;
        anyhow::Ok(apple.appareils().await?)
    };
    let Ok(Ok(appareils)) = tokio::time::timeout(Duration::from_secs(20), lu).await else {
        return INSCRITS.lock().unwrap().as_ref().map(|(_, l)| l.clone()).unwrap_or_default();
    };
    let l: std::collections::HashMap<String, u64> = appareils
        .iter()
        .filter(|a| a.etat != "DISABLED")
        .map(|a| {
            let quand = chrono::DateTime::parse_from_str(&a.ajoute, "%Y-%m-%dT%H:%M:%S%.f%z").map(|d| d.timestamp().max(0) as u64).unwrap_or(0);
            (cle_de(&a.udid), quand)
        })
        .collect();
    *INSCRITS.lock().unwrap() = Some((Instant::now(), l.clone()));
    l
}

/// iPhones (clés) que le profil de wda.ipa couvre ; relu seulement quand le fichier change. None : illisible.
pub(crate) fn couverts(chef: &Chef) -> Option<HashSet<String>> {
    let date = std::fs::metadata(&chef.reglages.ipa_wda).and_then(|m| m.modified()).ok();
    if let Some((d, c)) = chef.cache_couverts.lock().unwrap().as_ref()
        && *d == date
    {
        return c.clone();
    }
    let (c, profil) = match scx_signature::infos_profil_ipa(&chef.reglages.ipa_wda) {
        Ok(p) => (Some(cles_du_profil(&p.iphones)), json!({"expire": p.expire, "equipe": p.equipe, "iphones": p.iphones.len()})),
        // WDA livré sans signature (version téléchargée) : aucun iPhone couvert, tous à inscrire puis signer
        Err(e) if e.to_string().starts_with("pas de profil dans") => (Some(HashSet::new()), Value::Null),
        Err(_) => (None, Value::Null),
    };
    *chef.cache_couverts.lock().unwrap() = Some((date, c.clone()));
    *chef.profil_wda.lock().unwrap() = profil;
    c
}

/// Le profil de WDA de la ferme (fin de validité, équipe, nombre d'iPhones), null s'il n'y en a pas.
pub(crate) fn profil(chef: &Chef) -> Value {
    couverts(chef);
    chef.profil_wda.lock().unwrap().clone()
}

/// Les UDID d'un profil en clés de la ferme (sans tirets, en majuscules).
pub(crate) fn cles_du_profil(udids: &[String]) -> HashSet<String> {
    udids.iter().map(|u| cle_de(u)).collect()
}

/// Erreur de réseau (DNS, connexion, délai) plutôt qu'un refus d'Apple.
pub(crate) fn reseau_coupe(e: &str) -> bool {
    let e = e.to_lowercase();
    ["apple injoignable", "dns", "error sending request", "connection refused", "timed out", "network is unreachable", "name resolution"].iter().any(|m| e.contains(m))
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
    let avant_demandes = chef.a_signer.lock().unwrap().len();
    let absents = hors_profil(tels.iter().map(|t| t.cle.as_str()), &couverts);
    let inscrits = if absents.is_empty() { Default::default() } else { inscrits_chez_apple().await };
    for t in tels {
        if !absents.contains(&t.cle) {
            chef.attente_apple.lock().unwrap().remove(&t.cle);
            chef.a_signer.lock().unwrap().remove(&t.cle);
            continue;
        }
        // déjà inscrit chez Apple (signature demandée ici avant, ou depuis une autre machine) : en cours, depuis
        // la date d'inscription chez Apple, jamais remis à « Signer »
        if let Some(&quand) = inscrits.get(&t.cle) {
            let mut a = chef.a_signer.lock().unwrap();
            let d = a.entry(t.cle.clone()).or_insert(if quand > 0 { quand } else { u64::MAX });
            if quand > 0 && quand < *d {
                *d = quand;
            }
            if *d == u64::MAX {
                *d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
            }
        }
        // « signer_auto » coupé : seulement ceux qu'on a demandé de signer (ou déjà en cours chez Apple)
        if !chef.signer_auto()
            && !chef.a_signer.lock().unwrap().contains_key(&t.cle)
            && !chef.attente_apple.lock().unwrap().contains_key(&t.cle)
        {
            continue;
        }
        // début de la signature, gardé dans ferme.json (aussi pour les signatures d'office)
        let maintenant = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        let depuis = *chef.a_signer.lock().unwrap().entry(t.cle.clone()).or_insert(maintenant);
        let nouveau = SUIVIS.lock().unwrap().get_or_insert_with(HashSet::new).insert(t.cle.clone());
        if !nouveau {
            // déjà suivi (retiré puis rebranché pendant l'attente) : qu'il reste « attend Apple »
            chef.attente_apple.lock().unwrap().entry(t.cle.clone()).or_insert_with(
                || json!({"texte": "inscription chez Apple en cours", "etape": "traitement", "nom": t.nom(), "udid": t.udid, "depuis": depuis}),
            );
            continue;
        }
        chef.attente_apple.lock().unwrap().insert(
            t.cle.clone(),
            json!({"texte": "pas dans le profil de WDA : inscription chez Apple", "etape": "inscription", "nom": t.nom(), "udid": t.udid, "depuis": depuis}),
        );
        let (chef, nom, udid, cle) = (chef.clone(), t.nom(), t.udid.clone(), t.cle.clone());
        tokio::spawn(async move {
            if let Err(e) = suivre(&chef, &nom, &udid, &cle).await {
                chef.noter(&nom, &format!("signature impossible : {e:#}"), "nouvel essai dans 1 min");
                // pas de réseau (serveur qui démarre, coupure) : rien d'anormal, on réessaie sans alerter
                let reseau = reseau_coupe(&format!("{e:#}"));
                if let Some(v) = chef.attente_apple.lock().unwrap().get_mut(&cle) {
                    v["texte"] = json!(if reseau { "Apple injoignable pour l'instant (réseau) : nouvel essai dans 1 min".to_owned() } else { format!("signature impossible : {e:#}") });
                    v["erreur"] = json!(!reseau);
                }
            }
            SUIVIS.lock().unwrap().get_or_insert_with(HashSet::new).remove(&cle);
        });
    }
    if chef.a_signer.lock().unwrap().len() != avant_demandes {
        chef.garder_a_signer().await;
    }
}

/// Inscription chez Apple dès que l'iPhone est fié, avant le mode développeur et l'ajout à la ferme : le traitement
/// d'Apple (des heures) avance pendant ce temps. Le suivi et la re-signature restent à `examiner`, une fois l'iPhone
/// ajouté ; inscrire deux fois ne fait rien (`inscrire` rend l'appareil déjà inscrit).
pub(crate) fn inscrire_tot(chef: &Arc<Chef>, nom: &str, udid: &str, cle: &str) {
    if !chef.signer_auto() || couverts(chef).is_none_or(|c| c.contains(cle)) || scx_apple::Config::lire().is_err() {
        return;
    }
    let (chef, nom, udid) = (chef.clone(), nom.to_owned(), udid.to_owned());
    tokio::spawn(async move {
        match async { scx_apple::Apple::depuis_config()?.inscrire(&udid, &nom).await }.await {
            Ok(a) => chef.noter(&nom, &format!("inscrit au compte Apple : {}", a.etat), "Apple le traite pendant la préparation"),
            Err(e) => chef.noter(&nom, &format!("inscription Apple pas encore faite : {e:#}"), "réessayée une fois l'iPhone ajouté"),
        }
    });
}

pub async fn boucle(chef: Arc<Chef>) {
    while !chef.arrete() {
        tokio::time::sleep(RONDE).await;
        crate::livree::verifier(&chef).await;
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
    while appareil.etat != "ENABLED" {
        if appareil.etat == "DISABLED" {
            bail!("désactivé dans le compte Apple : réactive-le sur developer.apple.com");
        }
        // compté depuis le début de la signature (inscription chez Apple, même faite depuis une autre machine)
        let depuis = chef.a_signer.lock().unwrap().get(cle).copied();
        let maintenant = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        let duree = match depuis.map(|d| maintenant.saturating_sub(d) / 60) {
            Some(m) if m >= 120 => format!("{} h {:02}", m / 60, m % 60),
            Some(m) => format!("{m} min"),
            None => "0 min".into(),
        };
        attente(format!("Apple traite l'iPhone (depuis {duree} ; ça peut prendre jusqu'à 72 h, rien à faire)"), "traitement", &appareil.etat);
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
    // Tous ceux que le nouveau profil couvre sont signés : ceux qui voulaient WDA (et tournaient en CoreDevice ou en
    // captures en attendant) sont relancés dessus.
    if let Some(c) = couverts(chef) {
        chef.attente_apple.lock().unwrap().retain(|k, _| !c.contains(k));
        chef.a_signer.lock().unwrap().retain(|k, _| !c.contains(k));
        chef.garder_a_signer().await;
        let tels: Vec<_> = chef.telephones.lock().unwrap().clone();
        for t in tels.into_iter().filter(|t| c.contains(&t.cle) && t.video_effective(chef) == "wda") {
            chef.noter(&t.nom(), "signé : la session repart avec WDA", "");
            tokio::spawn(async move { t.relancer_session().await });
        }
    }
    Ok(())
}
