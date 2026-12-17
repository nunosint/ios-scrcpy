//! iOS 27 ferme tous les services USB d'un iPhone (« device is locked ») quand il n'a pas été vraiment déverrouillé
//! depuis 25 h (mesuré le 2026-12-17) : lockdownd le vérifie à chaque service (hasDeviceBeenUnlockedWithinNumberOfHours). Mesuré sur Exemple
//! le 2026-12-15 ; le code tapé dans l'invite d'XCTest ne compte pas. Rien ne se voit tant que la session vit : c'est
//! son redémarrage qui tombe (Exemple et Exemple, à la mise à jour de 12:46). Plus d'image, plus de tunnel, donc plus
//! de doigt pour taper le code. Mais WDA, tenu par son gardien, se joint par usbmux sans ces services : il allume
//! l'écran, ouvre le pavé et touche le code. Après un vrai redémarrage WDA ne répond pas : il faut une personne.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, bail};
use idevice::provider::IdeviceProvider;

use crate::developpeur::MESSAGE_BFU;
use crate::wda::Wda;

/// Un code refusé n'est pas retapé avant ce temps : la ferme relance la session chaque minute, et quelques codes
/// faux de suite bloquent un iPhone.
const ENTRE_ESSAIS: Duration = Duration::from_secs(3600);

fn fichier_essai(udid: &str) -> PathBuf {
    let maison = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    maison.join(".local/share/scx").join(format!("code-wda-{udid}"))
}

/// Vrai s'il n'y a pas eu d'essai récent ; l'essai est noté avant de taper (une session tuée en route compte).
fn noter_essai(fichier: &Path, maintenant: SystemTime) -> bool {
    let recent = std::fs::metadata(fichier)
        .and_then(|m| m.modified())
        .is_ok_and(|t| maintenant.duration_since(t).map_or(true, |d| d < ENTRE_ESSAIS));
    if recent {
        return false;
    }
    if let Some(d) = fichier.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    // pas notable : on ne tape pas, sinon rien ne limiterait les essais
    std::fs::write(fichier, b"").is_ok()
}

pub async fn par_wda(provider: &Arc<dyn IdeviceProvider>, udid: &str) -> Result<()> {
    let wda = Wda::nouveau(provider.clone());
    if !wda.pret(Duration::from_secs(4)).await {
        bail!(MESSAGE_BFU);
    }
    let code = crate::session::code_iphone();
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_digit()) {
        bail!("iPhone verrouillé, iOS refuse l'USB : déverrouille-le une fois à la main (la ferme n'a pas son code)");
    }
    let refus = "iPhone verrouillé, iOS refuse l'USB : déverrouille-le une fois à la main";
    if wda.ecran_eteint().await {
        // répond une erreur quand l'iPhone est verrouillé, mais l'écran s'allume
        let _ = wda.bouton("accueil").await;
        tokio::time::sleep(Duration::from_millis(800)).await;
    }
    // ouvre la session WDA, qui donne la taille de l'écran
    wda.session("GET", "/window/size", None).await?;
    let Some((l, h)) = wda.taille() else { bail!("{refus} (taille de l'écran inconnue)") };
    let mut touches = None;
    for _ in 0..3 {
        wda.geste(&[(l / 2.0, h * 0.96), (l / 2.0, h * 0.4)], 200).await?;
        tokio::time::sleep(Duration::from_millis(1000)).await;
        touches = wda.touches_code().await;
        if touches.is_some() {
            break;
        }
    }
    let Some(touches) = touches else { bail!("{refus} (pavé du code pas affiché)") };
    let essai = fichier_essai(udid);
    if !noter_essai(&essai, SystemTime::now()) {
        bail!("{refus} (code déjà essayé il y a moins d'une heure)");
    }
    for c in code.chars() {
        let (x, y) = touches[&c];
        wda.geste(&[(l * x, h * y)], 40).await?;
    }
    let fin = Instant::now() + Duration::from_secs(12);
    while Instant::now() < fin {
        tokio::time::sleep(Duration::from_millis(800)).await;
        if crate::doigt::tunnel(&**provider).await.is_ok() {
            let _ = std::fs::remove_file(&essai);
            return Ok(());
        }
    }
    bail!("{refus} (code tapé par WDA, sans effet)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_seul_code_par_heure() {
        let f = std::env::temp_dir().join(format!("scx-code-wda-{}", std::process::id()));
        let _ = std::fs::remove_file(&f);
        let t = SystemTime::now();
        assert!(noter_essai(&f, t));
        assert!(!noter_essai(&f, t + Duration::from_secs(60)), "la ferme relance chaque minute");
        assert!(!noter_essai(&f, t - Duration::from_secs(600)), "horloge reculée : on ne tape pas");
        assert!(noter_essai(&f, t + ENTRE_ESSAIS + Duration::from_secs(5)));
        let _ = std::fs::remove_file(&f);
        assert!(!noter_essai(Path::new("/dev/null/impossible"), t), "pas notable : pas tapé");
    }
}
