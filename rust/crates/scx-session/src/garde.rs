//! WDA gardé en vie entre deux sessions (`--garder-wda`).
//!
//! XCTest vit tant que la connexion de l'ordinateur qui l'a lancé reste ouverte : un WDA lancé par la session
//! mourait quelques secondes après elle, et la session suivante attendait ~35 s qu'on le relance. Le testeur est
//! donc tenu par un petit processus à part (`scx wda-garde`), dans son propre groupe : il survit à la session et à
//! la relance de la ferme, et la session suivante se rebranche sur WDA aussitôt. Un seul gardien par iPhone.
//! Sous systemd, son groupe à part ne suffit pas : le service de la ferme doit être en KillMode=process, sinon
//! systemd le tue avec la ferme (et un iPhone verrouillé ne laisse pas relancer WDA).

use anyhow::{Context, Result, anyhow};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::wda::Wda;

fn dossier() -> PathBuf {
    let maison = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    maison.join(".local/share/scx")
}

/// Le fichier qui garde le numéro du gardien de cet iPhone.
pub fn fichier_pid(udid: &str) -> PathBuf {
    dossier().join(format!("wda-garde-{udid}.pid"))
}

fn journal_garde(udid: &str) -> PathBuf {
    dossier().join(format!("wda-garde-{udid}.log"))
}

/// Le gardien de cet iPhone s'il tourne (vérifié : c'est bien un `scx wda-garde` pour cet UDID).
pub fn gardien(udid: &str) -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(fichier_pid(udid)).ok()?.trim().parse().ok()?;
    let ligne = scx_device::systeme::ligne_de_commande(pid);
    (ligne.contains("wda-garde") && ligne.contains(udid)).then_some(pid)
}

/// Arrête le gardien de cet iPhone (WDA s'arrête avec lui).
pub fn arreter(udid: &str) {
    if let Some(pid) = gardien(udid) {
        scx_device::systeme::arreter(pid);
    }
    let _ = std::fs::remove_file(fichier_pid(udid));
}

/// Lance WDA par un gardien détaché, et attend qu'il réponde.
pub async fn lancer(udid: &str, bundle: &str, wda: &Wda, delai: Duration) -> Result<()> {
    arreter(udid);
    std::fs::create_dir_all(dossier())?;
    let sortie = std::fs::OpenOptions::new().create(true).append(true).open(journal_garde(udid))?;
    let mut commande = std::process::Command::new(std::env::current_exe().context("chemin de scx")?);
    commande
        .args(["wda-garde", "-u", udid, "--bundle", bundle])
        .env_remove(scx_device::systeme::ARRET_PAR_ENTREE) // il survit à la session
        // chaque étape du lancement à l'heure dans son journal : un iPhone branché à l'instant y met 12 à 18 s
        .env("SCX_LOG", "warn,idevice::services::dvt::xctest=debug")
        .stdin(std::process::Stdio::null())
        .stdout(sortie.try_clone()?)
        .stderr(sortie);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        commande.process_group(0); // hors du groupe de la session : la relance de la ferme ne le tue pas
    }
    let mut enfant = commande.spawn().context("gardien de WDA")?;
    std::fs::write(fichier_pid(udid), enfant.id().to_string())?;
    let fin = Instant::now() + delai;
    while Instant::now() < fin {
        if let Some(etat) = enfant.try_wait()? {
            let _ = std::fs::remove_file(fichier_pid(udid));
            // la cause écrite par le gardien (dernière ligne non vide de son journal), et ce qu'elle veut dire
            let fin_journal = std::fs::read_to_string(journal_garde(udid)).unwrap_or_default();
            let cause = fin_journal.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_owned();
            return Err(anyhow!("gardien de WDA arrêté ({etat}) : {cause}{} (journal : {})", explication_refus(&cause), journal_garde(udid).display()));
        }
        if wda.pret(Duration::from_secs(2)).await {
            // le gardien n'est pas attendu : il vit sa vie (le système le récupère à sa fin)
            std::mem::forget(enfant);
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let _ = enfant.kill();
    let _ = std::fs::remove_file(fichier_pid(udid));
    Err(anyhow!("WDA n'a pas répondu en {} s", delai.as_secs()))
}

/// Le corps de `scx wda-garde` : lance le testeur et le tient jusqu'à sa fin (ou SIGTERM).
pub async fn garder(udid: &str, bundle: &str) -> Result<()> {
    let iphone = scx_device::lister()
        .await?
        .into_iter()
        .find(|i| i.udid == udid)
        .ok_or_else(|| anyhow!("iPhone {udid} pas branché"))?;
    let h = iphone.lancer_wda(bundle, Duration::from_secs(90)).await.with_context(|| format!("WDA ({bundle})"))?;
    eprintln!("WDA prêt ({bundle}), gardé en vie");
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            r = h.wait() => eprintln!("WDA terminé : {r:?}"),
            _ = term.recv() => eprintln!("arrêt demandé"),
        }
    }
    #[cfg(not(unix))]
    {
        let r = h.wait().await;
        eprintln!("WDA terminé : {r:?}");
    }
    if gardien(udid).is_some_and(|p| p == std::process::id()) {
        let _ = std::fs::remove_file(fichier_pid(udid));
    }
    Ok(())
}

/// Ce que veut dire un refus de lancement d'iOS, en clair (vide si rien de connu).
pub fn explication_refus(erreur: &str) -> &'static str {
    let e = erreur.to_lowercase();
    if e.contains("explicitly trusted") || e.contains("invalid code signature") || e.contains("inadequate entitlements") {
        " — iOS n'a pas encore validé le profil de WDA : au premier lancement après une installation, l'iPhone \
          doit joindre Apple. Donne-lui internet (Wi-Fi ou données) le temps d'un lancement, ou touche WDA dans \
          Réglages › Général › VPN et gestion de l'appareil"
    } else if e.contains("refusé de lancer") {
        " — souvent le profil de WDA pas encore validé : après une installation, l'iPhone doit joindre Apple au \
          premier lancement (donne-lui internet : Wi-Fi ou données). Sinon : certificat qui a signé WDA révoqué \
          (re-signer : scx apple signer-wda, puis réinstaller), WDA signé pour d'autres iPhones ou profil expiré"
    } else {
        ""
    }
}

#[cfg(test)]
mod essais_refus {
    #[test]
    fn profil_non_valide_explique() {
        let e = "Unable to launch x because it has an invalid code signature, inadequate entitlements or its profile has not been explicitly trusted by the user.";
        assert!(super::explication_refus(e).contains("internet"));
        assert_eq!(super::explication_refus("unexpected response"), "");
        assert!(super::explication_refus("iOS a refusé de lancer l'app (NSError 2)").contains("internet"));
    }
}
