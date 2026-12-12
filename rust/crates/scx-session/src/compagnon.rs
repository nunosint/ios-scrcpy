//! App compagnon d'ios-scrcpy (dossier compagnon/) : elle lit l'état de l'iPhone avec les API publiques
//! d'iOS (réseau, VPN, proxy, cellulaire, batterie, état thermique…) et l'écrit dans Documents/etat.json.
//! scx la lance par CoreDevice, relit le fichier par house_arrest puis rend l'écran à l'app qui était devant.
//! Rien ne dépend de WDA ni du mode vidéo.

use anyhow::{Result, anyhow, bail};
use idevice::IdeviceService;
use idevice::afc::opcode::AfcFopenMode;
use idevice::house_arrest::HouseArrestClient;
use idevice::provider::IdeviceProvider;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const BUNDLE: &str = "com.nunosint.iphonecontrol.compagnon";
const FICHIER: &str = "Documents/etat.json";

/// Services du système toujours marqués « au premier plan » : ce ne sont pas l'app que l'on regarde.
const TOUJOURS_DEVANT: &[&str] = &["com.apple.InputUI", "com.apple.CarPlayApp", "com.apple.springboard", BUNDLE];

/// L'app au premier plan d'après les instruments (clé foregroundRunning). None : écran d'accueil ou verrouillé.
pub fn premier_plan(processus: &[plist::Dictionary]) -> Option<String> {
    processus
        .iter()
        .filter(|p| p.get("isApplication").and_then(|v| v.as_boolean()) == Some(true))
        .filter(|p| p.get("foregroundRunning").and_then(|v| v.as_boolean()) == Some(true))
        .filter(|p| !p.get("realAppName").and_then(|v| v.as_string()).unwrap_or("").starts_with("/System/Library/CoreServices/"))
        .filter_map(|p| p.get("bundleIdentifier").and_then(|v| v.as_string()))
        .find(|b| !TOUJOURS_DEVANT.contains(b))
        .map(str::to_owned)
}

/// L'app au premier plan de cet iPhone (None dans Some : écran d'accueil ; None : instruments muets). Les
/// instruments passent par un tunnel qui ne change pas de fil : on les interroge sur un fil à part.
pub async fn app_devant(iphone: &scx_device::Iphone) -> Option<Option<String>> {
    let iphone = iphone.clone();
    let tache = tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(8), iphone.processus_bruts()).await.ok()?.ok() })
    });
    tache.await.ok().flatten().map(|l| premier_plan(&l))
}

/// Le dernier état écrit par l'app (None : pas encore de fichier). Erreur claire si l'app n'est pas installée.
pub async fn lire(provider: &dyn IdeviceProvider) -> Result<Option<Value>> {
    let ha = HouseArrestClient::connect(provider).await?;
    let mut afc = match ha.vend_container(BUNDLE).await {
        Ok(a) => a,
        Err(e) if format!("{e:?}").contains("ApplicationLookupFailed") => bail!("{}", message_absente()),
        Err(e) => return Err(anyhow!("dossier de l'app compagnon illisible : {e}")),
    };
    let mut fd = match afc.open(FICHIER.to_owned(), AfcFopenMode::RdOnly).await {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    let brut = fd.read_entire().await?;
    let _ = fd.close().await;
    Ok(serde_json::from_slice(&brut).ok())
}

/// L'IPA du compagnon : $SCX_COMPAGNON_IPA, ~/.local/share/scx/compagnon.ipa, puis celle livrée dans l'app
/// (Contents/Resources/compagnon.ipa, à côté de scx).
pub fn ipa() -> Option<PathBuf> {
    let env = std::env::var("SCX_COMPAGNON_IPA").ok().filter(|v| !v.is_empty()).map(PathBuf::from);
    let maison = crate::session::chemin_maison("~/.local/share/scx/compagnon.ipa");
    let livree = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.parent()?.join("Resources/compagnon.ipa")));
    [env, Some(maison), livree].into_iter().flatten().find(|p| p.is_file())
}

/// Les profils qui peuvent servir, dans l'ordre : ceux du dossier de signature de scx, puis celui du WDA de la ferme.
fn profils(ipa_wda: Option<&Path>) -> Vec<(String, Vec<u8>)> {
    let mut l = Vec::new();
    let dossier = crate::session::chemin_maison("~/.config/scx/signature");
    if let Ok(entrees) = std::fs::read_dir(&dossier) {
        let mut chemins: Vec<PathBuf> = entrees.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "mobileprovision")).collect();
        chemins.sort();
        for c in chemins {
            if let Ok(b) = std::fs::read(&c) {
                l.push((c.file_name().unwrap_or_default().to_string_lossy().into_owned(), b));
            }
        }
    }
    if let Some(w) = ipa_wda
        && let Ok(b) = scx_signature::profil_embarque(w)
    {
        l.push(("profil du WDA de la ferme".into(), b));
    }
    l
}

/// Signe le compagnon pour cet iPhone (certificat de la machine, premier profil qui convient) et l'installe.
pub async fn installer(provider: &dyn IdeviceProvider, udid: &str, ipa_wda: Option<&Path>) -> Result<String> {
    let source = ipa().ok_or_else(|| anyhow!("IPA du compagnon introuvable : reconstruis l'app (paquet-mac.sh) ou pose-la dans ~/.local/share/scx/compagnon.ipa"))?;
    let (udid_, ipa_wda_) = (udid.to_owned(), ipa_wda.map(Path::to_path_buf));
    // signature : du calcul (hachage de chaque fichier), hors du fil de la session
    let signee = tokio::task::spawn_blocking(move || -> Result<(PathBuf, String)> {
        let dossier = crate::session::chemin_maison("~/.config/scx/signature");
        let identite = scx_signature::Identite::charger(&dossier)
            .map_err(|_| anyhow!("pas de certificat de signature sur cette machine : connecte un compte Apple dans Paramètres › Signature"))?;
        let mut raisons = Vec::new();
        for (nom, profil) in profils(ipa_wda_.as_deref()) {
            match scx_signature::profil_convient(&profil, identite.certificat_der(), BUNDLE, &udid_, std::time::SystemTime::now()) {
                Ok(()) => {
                    let sortie = std::env::temp_dir().join(format!("scx-compagnon-{}.ipa", udid_.replace('-', "")));
                    scx_signature::signer_ipa(&source, &sortie, &identite, &profil)?;
                    return Ok((sortie, nom));
                }
                Err(e) => raisons.push(e.to_string()),
            }
        }
        bail!("aucun profil ne permet de signer le compagnon pour cet iPhone ({})", if raisons.is_empty() { "aucun profil trouvé".into() } else { raisons.join(" ; ") })
    })
    .await??;
    let (fichier, profil) = signee;
    let r = idevice::utils::installation::install_package(provider, &fichier, None).await;
    let _ = std::fs::remove_file(&fichier);
    r.map_err(|e| anyhow!("installation du compagnon refusée par l'iPhone : {e}"))?;
    Ok(format!("App compagnon installée (signée avec {profil})"))
}

pub fn message_absente() -> String {
    "L'app compagnon ios-scrcpy n'est pas installée sur cet iPhone : installe-la depuis la fiche (Connectivité).".into()
}

/// Attend un état plus récent que `ancien` (son champ « quand », 0 : aucun) : l'app l'écrit à chaque passage
/// au premier plan. On compare à l'ancien fichier, pas à l'heure du Mac : les horloges peuvent différer.
pub async fn attendre(provider: &dyn IdeviceProvider, ancien: u64, delai: Duration) -> Result<Value> {
    let debut = Instant::now();
    loop {
        if let Some(e) = lire(provider).await? {
            if e["quand"].as_u64().unwrap_or(0) > ancien {
                return Ok(e);
            }
        }
        if debut.elapsed() > delai {
            bail!("l'app compagnon n'a pas répondu en {} s (ouverte ? iPhone verrouillé ?)", delai.as_secs());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

#[cfg(test)]
mod essais {
    use super::*;

    fn p(bundle: &str, chemin: &str, devant: bool) -> plist::Dictionary {
        let mut d = plist::Dictionary::new();
        d.insert("isApplication".into(), true.into());
        d.insert("bundleIdentifier".into(), bundle.into());
        d.insert("realAppName".into(), chemin.into());
        if devant {
            d.insert("foregroundRunning".into(), true.into());
        }
        d
    }

    #[test]
    fn premier_plan_ignore_les_services_toujours_devant() {
        let l = vec![
            p("com.apple.CarPlayApp", "/System/Library/CoreServices/CarPlay.app/CarPlay", true),
            p("com.apple.InputUI", "/Applications/InputUI.app/InputUI", true),
            p("com.apple.Preferences", "/Applications/Preferences.app/Preferences", false),
            p("com.burbn.instagram", "/var/containers/Bundle/Application/X/Instagram.app/Instagram", true),
        ];
        assert_eq!(premier_plan(&l).as_deref(), Some("com.burbn.instagram"));
        assert_eq!(premier_plan(&l[..3]), None, "écran d'accueil : aucune app devant");
        let avec_compagnon = vec![p(BUNDLE, "/var/containers/Bundle/Application/Y/Compagnon.app/Compagnon", true)];
        assert_eq!(premier_plan(&avec_compagnon), None);
    }
}
