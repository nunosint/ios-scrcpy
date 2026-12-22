//! Le mode développeur au lancement (`assurer_mode_developpeur` / `activer_a_la_main` de la V1) et l'iPhone avant
//! son premier déverrouillage (BFU : après un redémarrage, un iPhone à code refuse tout sur USB — image, tunnel,
//! doigt — tant qu'une personne ne l'a pas déverrouillé une fois).

use crate::session::journal;
use anyhow::{Result, bail};
use idevice::IdeviceService;
use idevice::lockdown::LockdownClient;
use idevice::services::amfi::AmfiClient;
use std::io::IsTerminal;
use std::path::Path;
use std::time::{Duration, Instant};

pub const MESSAGE_A_LA_MAIN: &str = "Mode développeur coupé sur un iPhone à code : l'activer à la main dans Réglages › \
     Confidentialité et sécurité › Mode développeur (l'option y est maintenant visible).";

pub const MESSAGE_BFU: &str = "iPhone revenu : déverrouille-le une fois à la main pour que la session reparte";

/// Écrit dans le journal pendant cette attente : la ferme le lit (`etape_demarrage`) et ne compte pas de panne.
pub const ATTEND_CODE: &str = "attend le code tapé à la main : repart dès qu'iOS accepte";
/// Écrit quand l'attente est finie (lu par la ferme aussi).
pub const CODE_ACCEPTE: &str = "code tapé, iOS accepte";

/// iOS refuse l'USB tant qu'une personne n'a pas tapé le code. On redemande toutes les 700 ms au lieu de s'arrêter :
/// la ferme ne relançait qu'au bout d'une minute un iPhone déjà déverrouillé (Exemple, 2026-12-20). Débranché, ou
/// rien au bout de 5 min : la session s'arrête et la ferme la relance aussitôt.
pub async fn attendre_le_code(provider: &dyn idevice::provider::IdeviceProvider) -> Result<()> {
    journal(ATTEND_CODE);
    let debut = Instant::now();
    while debut.elapsed() < Duration::from_secs(300) {
        tokio::time::sleep(Duration::from_millis(700)).await;
        match tokio::time::timeout(Duration::from_secs(5), crate::doigt::tunnel(provider)).await {
            Ok(Ok(_)) => {
                journal(&format!("{CODE_ACCEPTE} (après {:.0} s)", debut.elapsed().as_secs_f32()));
                return Ok(());
            }
            Ok(Err(e)) if signe_bfu(&format!("{e:#} {e:?}")) => {}
            _ => break,
        }
    }
    bail!(MESSAGE_BFU)
}

/// Redémarré, puis déverrouillé une fois : l'USB répond, mais iOS ne laisse poser l'image que tant que l'iPhone est
/// ouvert. Un essai de temps en temps tombait toujours sur un iPhone reverrouillé (Exemple, 2026-12-22) : on guette le
/// déverrouillage (lockdown, 40 ms) et on pose l'image aussitôt. Débranché, ou rien au bout de 5 min : la session
/// s'arrête et la ferme la relance aussitôt.
pub async fn attendre_image(iphone: &scx_device::Iphone, images: &Path) -> Result<()> {
    journal(ATTEND_CODE);
    let provider = iphone.provider();
    let (debut, mut muet) = (Instant::now(), 0);
    while debut.elapsed() < Duration::from_secs(300) {
        match verrouille(&*provider).await {
            Some(false) => {
                muet = 0;
                match iphone.monter_image(images).await {
                    Ok(_) => {
                        journal(&format!("{CODE_ACCEPTE} (après {:.0} s) : image développeur montée", debut.elapsed().as_secs_f32()));
                        return Ok(());
                    }
                    Err(e) if image_verrouillee(&e) => tokio::time::sleep(Duration::from_secs(2)).await, // reverrouillé entre-temps
                    Err(e) => return Err(e.context("image développeur")),
                }
            }
            Some(true) => muet = 0,
            None => {
                muet += 1;
                if muet >= 5 {
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
    bail!(MESSAGE_BFU)
}

/// Attend `max`, moins si l'iPhone est déverrouillé avant (2 s au moins : iOS peut refuser l'image juste après).
pub async fn ouvert_ou(udid: &str, max: Duration) {
    let fin = Instant::now() + max;
    tokio::time::sleep(Duration::from_secs(2)).await;
    while Instant::now() < fin {
        if let Some(i) = retrouver(udid).await
            && verrouille(&*i.provider()).await == Some(false)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
}

/// iOS refuse l'image parce que l'iPhone est verrouillé en ce moment (il répond pourtant par USB).
pub fn image_verrouillee(e: &anyhow::Error) -> bool {
    matches!(e.downcast_ref::<idevice::IdeviceError>(), Some(idevice::IdeviceError::DeviceLocked))
}

/// La raison affichée par /sante pendant cette attente (la même que la V1).
pub const RAISON_BFU: &str = "à déverrouiller à la main (premier déverrouillage après un redémarrage)";

/// L'erreur ressemble-t-elle au refus d'un iPhone avant son premier déverrouillage ?
pub fn signe_bfu(erreur: &str) -> bool {
    let e = erreur.to_lowercase();
    ["passwordprotected", "devicelocked", "device is locked", "passcode"].iter().any(|m| e.contains(m))
}

/// L'iPhone du même UDID tel qu'usbmuxd le voit maintenant (son numéro change à chaque branchement).
pub async fn retrouver(udid: &str) -> Option<scx_device::Iphone> {
    scx_device::lister().await.ok()?.into_iter().find(|i| i.udid == udid)
}

async fn statut(iphone: &scx_device::Iphone) -> Result<bool> {
    let provider = iphone.provider();
    Ok(tokio::time::timeout(Duration::from_secs(20), async { AmfiClient::connect(&*provider).await?.get_developer_mode_status().await })
        .await??)
}

async fn a_un_code(iphone: &scx_device::Iphone) -> bool {
    verrouille(&*iphone.provider()).await.unwrap_or(true)
}

/// Verrouillé par son code en ce moment ? None : pas de réponse.
pub async fn verrouille(provider: &dyn idevice::provider::IdeviceProvider) -> Option<bool> {
    let r = async {
        let mut ld = LockdownClient::connect(provider).await?;
        ld.start_session(&provider.get_pairing_file().await?).await?;
        ld.get_value(Some("PasswordProtected"), None).await
    };
    tokio::time::timeout(Duration::from_secs(3), r).await.ok()?.ok()?.as_boolean()
}

/// Un iPhone branché sans mode développeur : on l'active, comme s'il l'avait toujours eu (il redémarre tout seul).
/// Sur un iPhone à code, iOS refuse : on montre l'option dans Réglages et on attend qu'elle soit activée (seulement
/// devant un terminal : lancée par la ferme, la session s'arrête avec le message). Rend l'iPhone tel qu'il est
/// branché ensuite (il a pu redémarrer).
pub async fn assurer_mode_developpeur(iphone: scx_device::Iphone) -> Result<scx_device::Iphone> {
    match statut(&iphone).await {
        Ok(false) => {}
        _ => return Ok(iphone), // actif, ou statut illisible (iPhone ancien) : on n'y touche pas
    }
    println!("Mode développeur coupé : essai d'activation par USB…");
    let provider = iphone.provider();
    let r = async { AmfiClient::connect(&*provider).await?.enable_developer_mode().await }.await;
    if let Err(e) = r {
        if signe_bfu(&format!("{e:?}")) || a_un_code(&iphone).await {
            return activer_a_la_main(iphone, 600).await;
        }
        bail!("Mode développeur non activé : {e}");
    }
    println!("Mode développeur en cours d'activation : l'iPhone redémarre…");
    // il redémarre : on attend qu'il parte puis revienne, puis on accepte (iPhone sans code)
    let udid = iphone.udid.clone();
    let fin = Instant::now() + Duration::from_secs(60);
    while Instant::now() < fin && retrouver(&udid).await.is_some_and(|i| i.id_usb == iphone.id_usb) {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let fin = Instant::now() + Duration::from_secs(300);
    loop {
        if let Some(i) = retrouver(&udid).await {
            let p = i.provider();
            let accepte = async { AmfiClient::connect(&*p).await?.accept_developer_mode().await }.await;
            if accepte.is_ok() || statut(&i).await.unwrap_or(false) {
                println!("Mode développeur activé.");
                return Ok(i);
            }
        }
        if Instant::now() > fin {
            bail!("Mode développeur toujours coupé : active-le dans Réglages › Confidentialité et sécurité, puis relance.");
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

/// iOS refuse d'activer le mode développeur par USB sur un iPhone à code : on fait apparaître l'option dans
/// Réglages, puis on attend que la personne l'active (l'iPhone redémarre, on le perd un moment).
async fn activer_a_la_main(iphone: scx_device::Iphone, limite: u64) -> Result<scx_device::Iphone> {
    if let Err(e) = iphone.reveler_mode_developpeur().await {
        journal(&format!("option du mode développeur pas montrée : {e:#}"));
    }
    if !std::io::stdin().is_terminal() {
        // lancée par un superviseur (ferme) : personne pour toucher l'iPhone, on n'attend pas
        bail!(MESSAGE_A_LA_MAIN);
    }
    println!(
        "Mode développeur : l'iPhone a un code, iOS ne le laisse pas activer par USB.\n  Sur l'iPhone : Réglages › Confidentialité et \
         sécurité › Mode développeur (tout en bas), active-le.\n  Il redémarre : déverrouille-le, touche « Activer » et tape le code.\n  \
         J'attends ({} min au plus, Ctrl+C pour arrêter)…",
        limite / 60
    );
    let fin = Instant::now() + Duration::from_secs(limite);
    while Instant::now() < fin {
        tokio::time::sleep(Duration::from_secs(3)).await;
        if let Some(i) = retrouver(&iphone.udid).await
            && statut(&i).await.unwrap_or(false)
        {
            println!("Mode développeur activé.");
            return Ok(i);
        }
    }
    bail!("Mode développeur toujours coupé : active-le dans Réglages › Confidentialité et sécurité, puis relance.")
}

#[cfg(test)]
mod tests {
    #[test]
    fn refus_avant_le_premier_deverrouillage() {
        assert!(super::signe_bfu("tunnel CoreDevice: PasswordProtected"));
        assert!(super::signe_bfu("DeviceLocked"));
        assert!(!super::signe_bfu("connexion refusée"));
        assert!(super::MESSAGE_BFU.contains("déverrouille-le une fois à la main"));
    }

    #[test]
    fn image_refusee_car_verrouille() {
        assert!(super::image_verrouillee(&idevice::IdeviceError::DeviceLocked.into()));
        assert!(super::image_verrouillee(&anyhow::Error::from(idevice::IdeviceError::DeviceLocked).context("image")));
        assert!(!super::image_verrouillee(&idevice::IdeviceError::ServiceNotFound.into()));
        assert!(!super::image_verrouillee(&anyhow::anyhow!("autre chose")));
    }
}
