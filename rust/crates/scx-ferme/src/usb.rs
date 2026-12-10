//! Relancer la prise USB d'un iPhone, comme un débranchement-rebranchement (« ios_scrcpy.py --relancer-usb »
//! porté ici : la ferme n'a plus besoin de Python pour ça). Il faut root : `sudo -n`, jamais de mot de passe.
//!
//! Linux : le port du hub coupé puis rétabli (/sys/bus/usb/devices/…/port/disable), l'iPhone revient en ~2 s ;
//! à défaut « authorized » 0 puis 1. macOS : l'outil usb-reset (capture/usb_reset.c, compilé à la demande).

use anyhow::{Result, anyhow, bail};
use std::path::Path;
use std::time::Duration;

/// Numéro de série USB d'un iPhone : son UDID sans tirets, en majuscules.
pub(crate) fn serie_de(udid: &str) -> String {
    crate::cle_de(udid)
}

async fn sudo_sans_mot_de_passe() -> bool {
    tokio::process::Command::new("sudo")
        .args(["-n", "true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

/// Écrit `valeur` dans un fichier du système, par `sudo -n tee`.
async fn ecrire_root(fichier: &Path, valeur: &str) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut tee = tokio::process::Command::new("sudo")
        .args(["-n", "tee"])
        .arg(fichier)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    if let Some(mut entree) = tee.stdin.take() {
        entree.write_all(valeur.as_bytes()).await?;
    }
    let sortie = tee.wait_with_output().await?;
    if !sortie.status.success() {
        bail!("échec : {}", String::from_utf8_lossy(&sortie.stderr).trim());
    }
    Ok(())
}

/// Le dossier sysfs de l'appareil USB qui porte ce numéro de série, sous `racine` (/sys/bus/usb/devices).
pub(crate) fn appareil_sysfs(racine: &Path, serie: &str) -> Option<std::path::PathBuf> {
    let mut noms: Vec<_> = std::fs::read_dir(racine).ok()?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    noms.sort();
    noms.into_iter().find(|chemin| {
        std::fs::read_to_string(chemin.join("serial")).is_ok_and(|s| s.trim().eq_ignore_ascii_case(serie))
    })
}

pub(crate) async fn relancer_prise(udid: &str, script: &Path) -> Result<String> {
    let serie = serie_de(udid);
    if !sudo_sans_mot_de_passe().await {
        bail!("sudo demande un mot de passe : relance la prise depuis un terminal (ou sudo sans mot de passe)");
    }
    if cfg!(target_os = "linux") {
        let racine = Path::new("/sys/bus/usb/devices");
        let chemin = appareil_sysfs(racine, &serie).ok_or_else(|| anyhow!("aucun iPhone avec ce numéro sur l'USB"))?;
        let appareil = chemin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // Couper puis rétablir le port : vrai débranchement, l'iPhone revient en ~2 s (usbmuxd le revoit).
        // « authorized » seul le laisse sur place : usbmuxd ne le reprend qu'après ~60 s.
        if let Ok(port) = std::fs::canonicalize(chemin.join("port").join("disable")) {
            let mut ok = true;
            for valeur in ["1", "0"] {
                ok &= ecrire_root(&port, valeur).await.is_ok();
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            if ok {
                return Ok(format!("relancé : {appareil} (port coupé puis rétabli)"));
            }
        }
        let autorise = chemin.join("authorized");
        for valeur in ["0", "1"] {
            ecrire_root(&autorise, valeur).await?;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        return Ok(format!("relancé : {appareil}"));
    }
    if cfg!(target_os = "macos") {
        // l'outil du dépôt (à côté d'ios_scrcpy.py, s'il est là), sinon ~/.local/share/scx
        let depot = script.parent().map(Path::to_path_buf).unwrap_or_default();
        let source = depot.join("capture").join("usb_reset.c");
        let outil = if depot.join("bin").is_dir() { depot.join("bin").join("usb-reset") } else { crate::chemin_maison("~/.local/share/scx/usb-reset") };
        if !outil.is_file() {
            if !source.is_file() {
                bail!("usb-reset introuvable (capture/usb_reset.c du dépôt ios-scrcpy)");
            }
            if let Some(d) = outil.parent() {
                std::fs::create_dir_all(d)?;
            }
            let o = tokio::process::Command::new("cc")
                .args(["-O2", "-framework", "IOKit", "-framework", "CoreFoundation"])
                .arg(&source)
                .arg("-o")
                .arg(&outil)
                .output()
                .await?;
            if !o.status.success() {
                let err = String::from_utf8_lossy(&o.stderr);
                bail!("construction de usb-reset impossible (Xcode installé ?) : {}", err.chars().rev().take(300).collect::<String>().chars().rev().collect::<String>());
            }
        }
        let o = tokio::process::Command::new("sudo").arg("-n").arg(&outil).arg(&serie).output().await?;
        let texte = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)).trim().to_owned();
        if !o.status.success() {
            bail!("échec : {texte}");
        }
        return Ok(texte);
    }
    bail!("relance de la prise USB indisponible sur ce système (débranche et rebranche l'iPhone)")
}
