//! Les iPhones branchés qui ne sont pas encore dans la ferme y entrent seuls :
//! « Se fier », mode développeur, image développeur, ports libres, puis une ligne dans ferme.json.
//! S'il n'est pas dans le profil de WDA, signature.rs l'inscrit chez Apple et re-signe WDA ; la session installe
//! ensuite WDA elle-même à son premier démarrage.

use crate::{Chef, cle_de};
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Arrivées qui attendent « Se fier » : clé → signal « refaire la demande » (bouton de l'app).
static RENVOIS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Notify>>>> = LazyLock::new(Default::default);

/// Refait apparaître « Se fier » sur l'iPhone de cette arrivée ; false s'il n'attend pas « Se fier ».
pub fn redemander_confiance(cle: &str) -> bool {
    RENVOIS.lock().unwrap().get(cle).map(|n| n.notify_one()).is_some()
}

const RECHERCHE: Duration = Duration::from_secs(5);
const SE_FIER_MAX: Duration = Duration::from_secs(1800);
const MODE_DEV_MAX: Duration = Duration::from_secs(1800);
/// Absent de l'USB plus longtemps que ça : débranché. Vu de l'ordinateur, un redémarrage et un débranchement se
/// ressemblent (l'iPhone disparaît de l'USB dans les deux cas) ; seul le temps les sépare : un iPhone qui redémarre
/// (mode développeur) revient en moins d'une minute.
const ABSENT_MAX: Duration = Duration::from_secs(90);
/// Absent depuis ça : l'app l'affiche (« redémarrage ou débranché ? »).
const ABSENT_SIGNALE: Duration = Duration::from_secs(10);
const DEBRANCHE: &str = "débranché";
/// « Redemander » : l'iPhone vient d'être recoupé puis rétabli sur l'USB ; l'arrivée repart dès qu'il réapparaît.
const REBRANCHE: &str = "rebranché par logiciel";

pub async fn boucle(chef: Arc<Chef>) {
    while !chef.arrete() {
        tokio::time::sleep(RECHERCHE).await;
        let Ok(Ok(branches)) = tokio::time::timeout(Duration::from_secs(5), scx_device::lister()).await else {
            continue;
        };
        let connus: std::collections::HashSet<String> = chef.telephones.lock().unwrap().iter().map(|t| t.cle.clone()).collect();
        for iphone in branches {
            let cle = cle_de(&iphone.udid);
            if connus.contains(&cle) || chef.ignorer.lock().unwrap().contains(&cle) || chef.adoptions.lock().unwrap().contains_key(&cle) {
                continue;
            }
            // Adoption au clic : rien n'est fait sur l'iPhone (ni « Se fier », ni lecture de ses infos) tant que
            // la personne n'a pas accepté dans l'app ; il est seulement montré.
            if chef.demander_accord && !chef.acceptes.lock().unwrap().contains(&cle) {
                chef.adoptions.lock().unwrap().insert(
                    cle.clone(),
                    json!({"texte": "attend ton accord", "accord": false, "nom": format!("iPhone {}", &cle[cle.len().saturating_sub(6)..]),
                           "udid": iphone.udid, "etapes": [{"titre": "détecté", "heure": crate::maintenant_texte()}]}),
                );
                continue;
            }
            chef.adoptions.lock().unwrap().insert(
                cle.clone(),
                json!({"texte": "détecté", "nom": format!("iPhone {}", &cle[cle.len().saturating_sub(6)..]), "udid": iphone.udid,
                       "etapes": [{"titre": "détecté", "heure": crate::maintenant_texte()}]}),
            );
            {
                // Une nouvelle arrivée repart de zéro (iPhone effacé puis rebranché, par exemple).
                chef.historique_oublier(&cle);
                chef.histoire(&cle, &iphone.udid, "", "détecté");
            }
            let chef = chef.clone();
            tokio::spawn(async move {
                let udid = iphone.udid.clone();
                // L'adoption s'arrête dès que l'iPhone est débranché, à n'importe quelle étape (avant : l'attente du
                // mode développeur durait 30 min, iPhone branché ou non).
                let r = tokio::select! {
                    r = adopter(&chef, iphone) => r,
                    e = surveiller_branche(&chef, &cle, &udid) => Err(e),
                };
                match r {
                    Ok(()) => {
                        chef.adoptions.lock().unwrap().remove(&cle);
                    }
                    Err(e) if e.to_string() == REBRANCHE => {
                        chef.adoptions.lock().unwrap().remove(&cle); // repris au prochain passage, « Se fier » reposé
                    }
                    Err(e) if e.to_string() == DEBRANCHE => {
                        chef.noter(&udid, "iPhone débranché : arrivée arrêtée", "rebranche-le pour reprendre");
                        chef.adoptions.lock().unwrap().remove(&cle);
                    }
                    Err(e) => {
                        chef.noter(&udid, &format!("adoption impossible : {e:#}"), "nouvel essai dans 2 min");
                        // On réessaie au prochain branchement, ou dans 2 min s'il reste branché.
                        tokio::time::sleep(Duration::from_secs(120)).await;
                        chef.adoptions.lock().unwrap().remove(&cle);
                    }
                }
            });
        }
    }
}

/// Rend une erreur « débranché » quand l'iPhone est absent de l'USB depuis ABSENT_MAX ; marque « absent » (secondes)
/// dans le suivi tant qu'il manque, pour l'app. Une liste USB illisible ne compte pas comme une absence.
async fn surveiller_branche(chef: &Chef, cle: &str, udid: &str) -> anyhow::Error {
    let mut absent_depuis: Option<Instant> = None;
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let present = match tokio::time::timeout(Duration::from_secs(5), scx_device::lister()).await {
            Ok(Ok(l)) => l.iter().any(|i| i.udid == udid),
            _ => continue,
        };
        let absent = if present {
            absent_depuis = None;
            0
        } else {
            let d = absent_depuis.get_or_insert_with(Instant::now).elapsed();
            if d > ABSENT_MAX {
                return anyhow!(DEBRANCHE);
            }
            if d >= ABSENT_SIGNALE { d.as_secs() } else { 0 }
        };
        if let Some(s) = chef.adoptions.lock().unwrap().get_mut(cle) {
            if absent > 0 {
                s["absent"] = json!(absent);
            } else if let Some(o) = s.as_object_mut() {
                o.remove("absent");
            }
        }
    }
}

/// Nouvelle étape de l'adoption, horodatée (affichée par l'app).
fn etape(chef: &Chef, cle: &str, texte: &str) {
    let (udid, nom) = {
        let mut a = chef.adoptions.lock().unwrap();
        let suivi = a.entry(cle.to_owned()).or_insert_with(|| json!({"etapes": []}));
        suivi["texte"] = json!(texte);
        if let Some(e) = suivi["etapes"].as_array_mut() {
            e.push(json!({"titre": texte, "heure": crate::maintenant_texte()}));
        }
        (suivi["udid"].as_str().unwrap_or_default().to_owned(), suivi["nom"].as_str().unwrap_or_default().to_owned())
    };
    // Gardé sur le disque : les heures restent affichées après un redémarrage de la ferme.
    chef.histoire(cle, &udid, &nom, texte);
}

fn decrire(chef: &Chef, cle: &str, nom: &str, infos: &scx_device::Infos) {
    if let Some(s) = chef.adoptions.lock().unwrap().get_mut(cle) {
        s["nom"] = json!(nom);
        if !infos.modele.is_empty() {
            s["modele"] = json!(infos.modele);
        }
        if !infos.ios.is_empty() {
            s["ios"] = json!(infos.ios);
        }
        s["details"] = json!(infos.details);
    }
}

async fn adopter(chef: &Arc<Chef>, iphone: scx_device::Iphone) -> Result<()> {
    let udid = iphone.udid.clone();
    let cle = cle_de(&udid);
    chef.noter(&udid, "nouvel iPhone branché", "");

    // 1. « Se fier » (avant : le modèle et la couleur, si iOS les donne sans jumelage)
    if let Ok(i) = iphone.infos_sans_confiance().await {
        let nom = chef.adoptions.lock().unwrap().get(&cle).and_then(|s| s["nom"].as_str().map(str::to_owned)).unwrap_or_default();
        decrire(chef, &cle, &nom, &i);
    }
    if !(iphone.dossier_jumelage().await && iphone.infos().await.is_ok()) {
        etape(chef, &cle, "attend « Se fier »");
        chef.noter(&udid, "touche « Se fier » sur l'iPhone (déverrouille-le d'abord), puis tape le code", "");
        // le refus gardé par l'iPhone remonte dans l'arrivée : l'app montre la seule consigne qui marche (rebrancher)
        let annoncer = |m: &str| {
            chef.noter(&udid, m, "");
            let refus = m.contains("Ne pas se fier");
            if let Some(a) = chef.adoptions.lock().unwrap().get_mut(&cle) {
                a["refus"] = json!(refus);
            }
            // refusé : la question est reposée toute seule (USB recoupé) 10 s plus tard, sans clic
            if refus {
                let c = cle.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    redemander_confiance(&c);
                });
            }
        };
        // « Redemander » depuis l'app : la demande en cours est abandonnée et une neuve refait apparaître la question
        let renvoi = Arc::new(tokio::sync::Notify::new());
        RENVOIS.lock().unwrap().insert(cle.clone(), renvoi.clone());
        let fin = tokio::time::Instant::now() + SE_FIER_MAX;
        let r = loop {
            tokio::select! {
                r = tokio::time::timeout_at(fin, iphone.jumeler(&annoncer)) => break r,
                _ = renvoi.notified() => {
                    // iOS ne repose la question qu'à un nouveau branchement : on « rebranche » l'USB par logiciel
                    let u = udid.clone();
                    match tokio::task::spawn_blocking(move || scx_device::usb::rebrancher(&u)).await? {
                        Ok(()) => {
                            chef.noter(&udid, "« Se fier » redemandé : USB coupé puis rétabli, la question va réapparaître", "");
                            tokio::time::sleep(Duration::from_secs(3)).await;
                            RENVOIS.lock().unwrap().remove(&cle);
                            return Err(anyhow!(REBRANCHE));
                        }
                        Err(e) => chef.noter(&udid, &format!("« Se fier » redemandé (USB pas recoupé : {e:#})"), ""),
                    }
                }
            }
        };
        RENVOIS.lock().unwrap().remove(&cle);
        r.map_err(|_| anyhow!("« Se fier » pas touché en 30 min : débranche et rebranche-le"))??;
        chef.noter(&udid, "fié", "");
        etape(chef, &cle, "« Se fier » touché");
    }
    let infos = iphone.infos().await?;
    let nom = nom_libre(chef, &infos.nom, &cle);
    decrire(chef, &cle, &nom, &infos);
    // Apple met des heures à traiter un iPhone inscrit : l'inscription part tout de suite, pendant le mode développeur
    crate::signature::inscrire_tot(chef, &nom, &udid, &cle);
    etape(chef, &cle, "préparation");
    chef.noter(&nom, &format!("{} · iOS {}", infos.modele, infos.ios), "préparation : mode développeur, image");

    // 2. Mode développeur : la personne l'active dans Réglages (il faut le code de l'iPhone et un redémarrage).
    if !iphone.mode_developpeur().await? {
        // À distance si permis (iOS refuse quand l'iPhone a un code) : il redémarre, puis la demande
        // « Activer » s'affiche dessus. Sinon l'option est montrée dans Réglages et la personne l'active.
        let mut a_distance = false;
        if chef.mode_dev_auto() {
            match iphone.activer_mode_developpeur().await {
                Ok(()) => {
                    a_distance = true;
                    etape(chef, &cle, "mode développeur demandé : redémarrage");
                    chef.noter(&nom, "mode développeur activé à distance : l'iPhone redémarre", "déverrouille-le, puis confirme « Activer » et tape le code");
                }
                Err(e) => chef.noter(&nom, &format!("mode développeur pas activable à distance ({e:#})"), "iOS le refuse quand l'iPhone a un code : à faire dans Réglages"),
            }
        }
        if !a_distance {
            let _ = iphone.reveler_mode_developpeur().await;
            etape(chef, &cle, "attend le mode développeur");
            chef.noter(
                &nom,
                "active le mode développeur : Réglages › Confidentialité et sécurité › Mode développeur",
                "l'iPhone redémarre, puis confirme « Activer »",
            );
        }
        let debut = Instant::now();
        let mut demande_affichee = false;
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            // Après le redémarrage, il réapparaît sous un autre objet : on le recherche.
            let present = scx_device::lister().await.ok().and_then(|l| l.into_iter().find(|i| i.udid == udid));
            if let Some(i) = present {
                if i.mode_developpeur().await.unwrap_or(false) {
                    break;
                }
                // revenu après le redémarrage : la demande « Activer le mode développeur ? » s'affiche
                if a_distance && !demande_affichee && i.accepter_mode_developpeur().await.is_ok() {
                    demande_affichee = true;
                }
            }
            if debut.elapsed() > MODE_DEV_MAX {
                return Err(anyhow!("mode développeur pas activé en 30 min"));
            }
        }
        chef.noter(&nom, "mode développeur activé", "");
        etape(chef, &cle, "mode développeur activé");
    }
    let iphone = scx_device::lister()
        .await?
        .into_iter()
        .find(|i| i.udid == udid)
        .ok_or_else(|| anyhow!("débranché pendant la préparation"))?;

    // 3. Image développeur (iOS 17+ : signée par Apple pour cet iPhone).
    match iphone.monter_image(&chef.reglages.images).await {
        Ok(true) => {
            chef.noter(&nom, "image développeur montée", "");
            etape(chef, &cle, "image développeur montée");
        }
        Ok(false) => {}
        Err(e) => chef.noter(&nom, &format!("image développeur pas montée : {e:#}"), "la session réessaiera"),
    }

    // 4. Ports et ligne dans ferme.json (écrit d'un coup, relu juste avant).
    let verrou = chef.verrou_config.lock().await;
    let (port, port_wda, port_video) = ports_libres(chef);
    let ligne = json!({
        "nom": nom, "udid": udid, "port": port, "ajoute": crate::maintenant_texte(),
        "options": ["--port-wda", port_wda.to_string(), "--port-video", port_video.to_string()],
    });
    let mut config: Value = serde_json::from_slice(&std::fs::read(&chef.reglages.config)?)?;
    let deja = config
        .get("telephones")
        .and_then(|t| t.as_array())
        .is_some_and(|t| t.iter().any(|l| l.get("udid").and_then(|u| u.as_str()).map(cle_de) == Some(cle.clone())));
    if deja {
        return Ok(());
    }
    config
        .as_object_mut()
        .ok_or_else(|| anyhow!("ferme.json n'est pas un objet"))?
        .entry("telephones")
        .or_insert(json!([]))
        .as_array_mut()
        .ok_or_else(|| anyhow!("« telephones » n'est pas une liste"))?
        .push(ligne.clone());
    let provisoire = chef.reglages.config.with_extension("json.nouveau");
    std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
    std::fs::rename(&provisoire, &chef.reglages.config)?;
    let index = chef.telephones.lock().unwrap().len();
    let tel = chef.creer_telephone(&ligne, index);
    chef.telephones.lock().unwrap().push(tel.clone());
    chef.enregistrer_jetons();
    // lâché avant examiner : il réécrit ferme.json (a_signer) sous ce même verrou, qui ne se reprend pas. Gardé, la
    // ferme se figeait pour de bon sur un iPhone déjà inscrit chez Apple (session jamais lancée, config bloquée).
    drop(verrou);
    chef.noter(&nom, "ajouté à la ferme", &format!("port {port}, WDA {port_wda}"));
    crate::signature::examiner(chef).await;
    tokio::spawn(tel.clone().boucle(chef.clone()));
    tel.ouvrir();
    Ok(())
}

pub(crate) fn nom_libre(chef: &Chef, nom: &str, cle: &str) -> String {
    let base = if nom.is_empty() || nom == "iPhone" { format!("iPhone {}", &cle[cle.len().saturating_sub(6)..]) } else { nom.to_owned() };
    let pris: std::collections::HashSet<String> = chef.telephones.lock().unwrap().iter().map(|t| t.nom()).collect();
    let (mut nom, mut n) = (base.clone(), 2);
    while pris.contains(&nom) {
        nom = format!("{base} {n}");
        n += 1;
    }
    nom
}

/// Ports du nouvel iPhone : à la suite de ceux de la ferme (même écart), libres sur cette machine.
pub(crate) fn ports_libres(chef: &Chef) -> (u16, u16, u16) {
    let tels = chef.telephones.lock().unwrap().clone();
    let option = |t: &crate::Telephone, nom: &str, defaut: u16| -> u16 {
        t.options.iter().position(|o| o == nom).and_then(|i| t.options.get(i + 1)).and_then(|p| p.parse().ok()).unwrap_or(defaut)
    };
    let mut ports: Vec<u16> = tels.iter().map(|t| t.port_voulu).collect();
    ports.sort();
    let pas = ports.windows(2).filter(|w| w[1] > w[0]).map(|w| w[1] - w[0]).min().unwrap_or(1);
    let mut pris: std::collections::HashSet<u16> = ports.iter().copied().collect();
    // ports réellement pris par les sessions (un autre que le voulu s'il était occupé), et celui de la ferme
    pris.extend(tels.iter().map(|t| t.port()));
    pris.insert(chef.reglages.port_api);
    pris.extend(tels.iter().map(|t| option(t, "--port-wda", 8100)));
    pris.extend(tels.iter().map(|t| option(t, "--port-video", 9100)));
    let libre = |p: u16| !pris.contains(&p) && std::net::TcpListener::bind(("0.0.0.0", p)).is_ok();
    let mut port = ports.last().copied().unwrap_or(8700) + pas;
    while !libre(port) {
        port += pas;
    }
    let mut wda = tels.iter().map(|t| option(t, "--port-wda", 8100)).max().unwrap_or(8100) + 1;
    while !libre(wda) {
        wda += 1;
    }
    let mut video = tels.iter().map(|t| option(t, "--port-video", 9100)).max().unwrap_or(9100) + 1;
    while !libre(video) {
        video += 1;
    }
    (port, wda, video)
}
