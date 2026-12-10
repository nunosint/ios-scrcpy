//! Le tunnel go-ios partagé des sessions Python (V1) : « --tunnel-port P » dans les options de la ferme, un seul
//! tunnel pour toute la ferme au lieu d'un par iPhone (charge divisée par 15 sur une ferme de 19 iPhones).
//!
//! La session Rust n'en a pas besoin (tunnel CoreDevice monté dans le programme). Le tunnel n'est donc lancé que
//! si au moins une session Python voulue le demande, et arrêté quand plus aucune ne s'en sert. Un tunnel qui
//! répond déjà sur le port (service ios-tunnel de systemd, en root) est utilisé tel quel, jamais touché.
//! « tunnel_go_ios »: false dans ferme.json : la ferme n'en lance jamais.

use crate::{Chef, Moteur};
use anyhow::{Context, Result, anyhow};
use serde_json::json;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const RONDE: Duration = Duration::from_secs(5);
/// s : un tunnel lancé doit répondre dans ce délai
const PRET_MAX: Duration = Duration::from_secs(20);

/// Le port d'information du tunnel répond-il (127.0.0.1) ?
pub(crate) async fn repond(port: u16) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_secs(1), tokio::net::TcpStream::connect(("127.0.0.1", port))).await,
        Ok(Ok(_))
    )
}

/// go-ios : « go_ios » de ferme.json, sinon bin/ios à côté d'ios_scrcpy.py (comme la session Python), sinon
/// « ios » dans le PATH.
pub(crate) fn chemin_go_ios(chef: &Chef) -> Option<PathBuf> {
    if let Some(p) = &chef.go_ios {
        return p.is_file().then(|| p.clone());
    }
    let a_cote = chef.reglages.script.parent().map(|d| d.join("bin").join("ios"));
    if let Some(p) = a_cote.filter(|p| p.is_file()) {
        return Some(p);
    }
    std::env::var_os("PATH").and_then(|chemins| std::env::split_paths(&chemins).map(|d| d.join("ios")).find(|p| p.is_file()))
}

/// Ports de tunnel que les sessions Python voulues attendent (iPhone débranché : pas de session, pas de tunnel ;
/// usbmuxd muet : on ne sait pas, le tunnel est gardé).
pub(crate) fn ports_demandes(chef: &Chef) -> HashSet<u16> {
    let tels: Vec<_> = chef.telephones.lock().unwrap().clone();
    tels.iter()
        .filter(|t| t.voulu() && chef.branche(&t.cle) != Some(false) && t.moteur(chef) == Moteur::Python)
        .filter_map(|t| t.port_tunnel(chef))
        .collect()
}

fn noter_etat(chef: &Chef, port: u16, etat: &str, message: &str) {
    chef.etat_tunnels.lock().unwrap().insert(port, json!({"port": port, "etat": etat, "message": message}));
}

/// Le tunnel du port répond, ou il est lancé (s'il n'y en a pas d'autre) et attendu.
pub(crate) async fn assurer(chef: &Chef, port: u16) -> Result<()> {
    let mut lances = chef.tunnels.lock().await;
    let a_nous = match lances.get_mut(&port) {
        Some(e) => e.try_wait().ok().flatten().is_none(),
        None => false,
    };
    if repond(port).await {
        if a_nous {
            noter_etat(chef, port, "lancé", "lancé par la ferme pour les sessions Python");
        } else {
            lances.remove(&port);
            noter_etat(chef, port, "externe", "déjà en route (service à part)");
        }
        return Ok(());
    }
    if let Some(mut ancien) = lances.remove(&port) {
        arreter_processus(&mut ancien).await;
        chef.noter("ferme", &format!("tunnel go-ios du port {port} muet"), "relancé");
    }
    if !chef.tunnel_auto {
        let m = format!("aucun tunnel go-ios sur le port {port} (« tunnel_go_ios »: false : lance le service ios-tunnel)");
        noter_etat(chef, port, "absent", &m);
        return Err(anyhow!(m));
    }
    let Some(go_ios) = chemin_go_ios(chef) else {
        let m = format!("go-ios introuvable : il faut le tunnel du port {port} pour les sessions Python (installe la V1)");
        noter_etat(chef, port, "absent", &m);
        return Err(anyhow!(m));
    };
    let journal = chef.dossier_journaux.join("tunnel-go-ios.log");
    let sortie = std::fs::OpenOptions::new().create(true).append(true).open(&journal)?;
    // --userspace : sans sudo ; l'identité de jumelage rangée comme le fait la session Python
    let paires = crate::chemin_maison("~/.config/ios-scrcpy");
    let _ = std::fs::create_dir_all(&paires);
    let mut commande = tokio::process::Command::new(&go_ios);
    commande
        .args(["tunnel", "start", "--userspace", &format!("--tunnel-info-port={port}")])
        .arg(format!("--pair-record-path={}", paires.display()))
        .stdin(std::process::Stdio::null())
        .stdout(sortie.try_clone()?)
        .stderr(sortie)
        .process_group(0)
        .kill_on_drop(true);
    let mut enfant = commande.spawn().with_context(|| format!("go-ios pas lancé ({})", go_ios.display()))?;
    chef.noter("ferme", &format!("tunnel go-ios lancé (port {port})"), "pour les sessions Python");
    noter_etat(chef, port, "démarrage", "lancé par la ferme, attend sa réponse");
    let debut = Instant::now();
    while debut.elapsed() < PRET_MAX {
        if repond(port).await {
            lances.insert(port, enfant);
            noter_etat(chef, port, "lancé", "lancé par la ferme pour les sessions Python");
            return Ok(());
        }
        if let Some(statut) = enfant.try_wait().ok().flatten() {
            let m = format!("tunnel go-ios arrêté au démarrage ({statut}) : voir {}", journal.display());
            noter_etat(chef, port, "en panne", &m);
            return Err(anyhow!(m));
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    arreter_processus(&mut enfant).await;
    let m = format!("tunnel go-ios muet après {} s : voir {}", PRET_MAX.as_secs(), journal.display());
    noter_etat(chef, port, "en panne", &m);
    Err(anyhow!(m))
}

/// Arrêt poli (SIGTERM au groupe), puis tué.
async fn arreter_processus(enfant: &mut tokio::process::Child) {
    if let Some(pid) = enfant.id() {
        unsafe { libc::killpg(pid as i32, libc::SIGTERM) };
        if tokio::time::timeout(Duration::from_secs(3), enfant.wait()).await.is_ok() {
            return;
        }
        unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
    }
    let _ = tokio::time::timeout(Duration::from_secs(3), enfant.wait()).await;
}

/// Toutes les 5 s : les tunnels demandés répondent (relancés sinon), ceux que plus personne ne demande s'arrêtent.
pub async fn boucle(chef: Arc<Chef>) {
    let mut erreurs: std::collections::HashMap<u16, String> = Default::default();
    while !chef.arrete() {
        let demandes = ports_demandes(&chef);
        for &port in &demandes {
            match assurer(&chef, port).await {
                Ok(()) => {
                    erreurs.remove(&port);
                }
                Err(e) => {
                    let texte = format!("{e:#}");
                    // noté une fois, pas toutes les 5 s
                    if erreurs.get(&port) != Some(&texte) {
                        chef.noter("ferme", &texte, "");
                        erreurs.insert(port, texte);
                    }
                }
            }
        }
        let a_arreter: Vec<u16> = chef.tunnels.lock().await.keys().copied().filter(|p| !demandes.contains(p)).collect();
        for port in a_arreter {
            if let Some(mut e) = chef.tunnels.lock().await.remove(&port) {
                arreter_processus(&mut e).await;
                chef.noter("ferme", &format!("tunnel go-ios arrêté (port {port})"), "plus aucune session Python ne s'en sert");
            }
        }
        chef.etat_tunnels.lock().unwrap().retain(|p, _| demandes.contains(p));
        erreurs.retain(|p, _| demandes.contains(p));
        tokio::time::sleep(RONDE).await;
    }
}

/// À l'arrêt de la ferme : ses tunnels s'arrêtent (un tunnel externe n'est jamais touché).
pub async fn tout_arreter(chef: &Chef) {
    let lances: Vec<_> = chef.tunnels.lock().await.drain().collect();
    for (_, mut e) in lances {
        arreter_processus(&mut e).await;
    }
    chef.etat_tunnels.lock().unwrap().clear();
}
