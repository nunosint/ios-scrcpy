//! L'app « ios-scrcpy » de l'iPhone (WDA) livrée avec cette version, signée ici dès qu'elle change. Avant, seules les
//! mises à jour des serveurs le faisaient : le Mac gardait celle d'il y a des jours, qui plantait à l'ouverture
//! (SE EA201E, 2026-12-17). Les sessions la posent ensuite sur les iPhones (scx-session, garder_app_a_jour).

use crate::Chef;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// L'app non signée : Resources de l'app du Mac ou du PC, sinon celle qu'une mise à jour a déposée sur un serveur.
fn livree() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok().and_then(|e| std::fs::canonicalize(e).ok());
    let dossier = exe.as_deref().and_then(Path::parent);
    [
        dossier.and_then(Path::parent).map(|d| d.join("Resources/wda.ipa")).filter(|_| cfg!(target_os = "macos")),
        dossier.map(|d| d.join("Resources/wda.ipa")).filter(|_| cfg!(windows)),
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/scx-wda-non-signe.ipa")).filter(|_| cfg!(target_os = "linux")),
    ]
    .into_iter()
    .flatten()
    .find(|f| f.is_file())
}

pub(crate) fn sha256(f: &Path) -> Result<String> {
    let d = ring::digest::digest(&ring::digest::SHA256, &std::fs::read(f)?);
    Ok(d.as_ref().iter().map(|o| format!("{o:02X}")).collect())
}

/// Signe `livree` à la place de `ipa` si elle a changé depuis la dernière fois (somme notée à côté, au même endroit
/// et au même format qu'installer/windows.ps1). Vrai si l'app vient d'être remplacée.
pub(crate) fn signer_si_change(livree: &Path, ipa: &Path, signature: &Path) -> Result<bool> {
    let profil = signature.join("wda.mobileprovision");
    if !profil.is_file() {
        return Ok(false); // pas de compte Apple ici : la ferme reste en CoreDevice
    }
    let marque = ipa.with_file_name("wda-livre.sha256");
    let somme = sha256(livree)?;
    if ipa.is_file() && std::fs::read_to_string(&marque).is_ok_and(|m| m.trim().eq_ignore_ascii_case(&somme)) {
        return Ok(false);
    }
    // mise à jour d'un serveur Linux : déjà signée par son script, qui en garde la copie (« .signe »)
    let deja = ipa.is_file() && sha256(&livree.with_extension("ipa.signe")).is_ok_and(|s| s == somme);
    if !deja {
        let identite = scx_signature::Identite::charger(signature)?;
        let nouveau = ipa.with_extension("ipa.nouveau");
        scx_signature::signer_ipa(livree, &nouveau, &identite, &std::fs::read(&profil)?)?;
        let _ = std::fs::copy(ipa, ipa.with_extension("ipa.avant"));
        std::fs::rename(&nouveau, ipa).context("remplacement de l'app signée")?;
    }
    std::fs::write(&marque, somme)?;
    Ok(!deja)
}

/// Au démarrage de la ferme, puis à chaque ronde : une app livrée plus récente est signée tout de suite.
pub(crate) async fn verifier(chef: &Arc<Chef>) {
    let Some(source) = livree() else { return };
    let _verrou = chef.verrou_signature.lock().await;
    let ipa = chef.reglages.ipa_wda.clone();
    let r = tokio::task::spawn_blocking(move || signer_si_change(&source, &ipa, &scx_apple::dossier_signature())).await;
    match r {
        Ok(Ok(true)) => chef.noter("ferme", "app de l'iPhone : nouvelle version signée", "posée sur chaque iPhone dès qu'il est libre"),
        Ok(Ok(false)) => {}
        Ok(Err(e)) => chef.noter("ferme", &format!("app de l'iPhone pas signée : {e:#}"), "l'ancienne reste"),
        Err(_) => {}
    }
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn rien_a_signer() {
        let d = std::env::temp_dir().join(format!("scx-livree-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (livree, ipa) = (d.join("livree.ipa"), d.join("wda.ipa"));
        std::fs::write(&livree, "abc").unwrap();
        std::fs::write(&ipa, "ancienne").unwrap();
        assert_eq!(sha256(&livree).unwrap(), "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD");
        assert!(!signer_si_change(&livree, &ipa, &d).unwrap(), "sans profil Apple : rien");
        std::fs::write(d.join("wda.mobileprovision"), "x").unwrap();
        assert!(signer_si_change(&livree, &ipa, &d).is_err(), "changée, mais pas de clé : erreur dite");
        assert_eq!(std::fs::read_to_string(&ipa).unwrap(), "ancienne", "l'ancienne reste");
        std::fs::write(d.join("livree.ipa.signe"), "abc").unwrap();
        assert!(!signer_si_change(&livree, &ipa, &d).unwrap(), "déjà signée par la mise à jour du serveur");
        std::fs::remove_file(d.join("livree.ipa.signe")).unwrap();
        assert!(!signer_si_change(&livree, &ipa, &d).unwrap(), "notée : plus rien à faire");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
