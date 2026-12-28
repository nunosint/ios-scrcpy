//! Signer WDA sans Xcode : la clé et le certificat de scx (créés par « scx apple certificat ») et le profil
//! « scx WDA ». Marche sous Linux, Windows et macOS (bibliothèque apple-codesign).

use anyhow::{Context, Result, anyhow, bail};
use apple_codesign::{BundleSigner, SettingsScope, SigningSettings};
use base64::Engine;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use x509_certificate::CapturedX509Certificate;

#[cfg(test)]
mod essais;

pub struct Identite {
    cle: apple_codesign::cryptography::InMemoryPrivateKey,
    certificat: CapturedX509Certificate,
}

impl Identite {
    /// Lit cle.pem (PKCS#8) et certificat.der dans le dossier de signature de scx.
    pub fn charger(dossier: &Path) -> Result<Identite> {
        let pem = std::fs::read_to_string(dossier.join("cle.pem")).context("clé de signature absente : « scx apple certificat »")?;
        let corps: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        let der = base64::engine::general_purpose::STANDARD.decode(corps.trim())?;
        let cle = apple_codesign::cryptography::InMemoryPrivateKey::from_pkcs8_der(&der)
            .map_err(|e| anyhow!("clé de signature illisible : {e}"))?;
        let certificat = CapturedX509Certificate::from_der(std::fs::read(dossier.join("certificat.der"))?)
            .map_err(|e| anyhow!("certificat illisible : {e}"))?;
        Ok(Identite { cle, certificat })
    }
}

/// Le .mobileprovision embarqué dans une IPA (Payload/X.app/embedded.mobileprovision).
pub fn profil_embarque(ipa: &Path) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(ipa).with_context(|| format!("{} illisible", ipa.display()))?)?;
    let nom = archive
        .file_names()
        .find(|n| n.starts_with("Payload/") && n.ends_with(".app/embedded.mobileprovision") && n.matches('/').count() == 2)
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("pas de profil dans {}", ipa.display()))?;
    let mut contenu = Vec::new();
    archive.by_name(&nom)?.read_to_end(&mut contenu)?;
    Ok(contenu)
}

/// Le plist (XML) contenu dans un .mobileprovision (enveloppe CMS signée par Apple).
fn plist_du_profil(profil: &[u8]) -> Result<plist::Dictionary> {
    let debut = profil.windows(5).position(|w| w == b"<?xml").ok_or_else(|| anyhow!("profil sans plist"))?;
    let fin = profil.windows(8).rposition(|w| w == b"</plist>").ok_or_else(|| anyhow!("profil coupé"))? + 8;
    let v: plist::Value = plist::from_bytes(&profil[debut..fin])?;
    v.into_dictionary().ok_or_else(|| anyhow!("profil : plist inattendu"))
}

fn dossier_temporaire() -> PathBuf {
    std::env::temp_dir().join(format!("scx-signe-{}-{}", std::process::id(), std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()))
}

fn extraire(ipa: &Path, dest: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(ipa).with_context(|| format!("{} illisible", ipa.display()))?)?;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i)?;
        let Some(chemin) = f.enclosed_name() else { bail!("chemin suspect dans l'IPA") };
        let cible = dest.join(chemin);
        if f.is_dir() {
            std::fs::create_dir_all(&cible)?;
            continue;
        }
        std::fs::create_dir_all(cible.parent().unwrap())?;
        let mut contenu = Vec::new();
        f.read_to_end(&mut contenu)?;
        #[cfg(unix)]
        if f.is_symlink() {
            std::os::unix::fs::symlink(String::from_utf8_lossy(&contenu).as_ref(), &cible)?;
            continue;
        }
        std::fs::write(&cible, &contenu)?;
        #[cfg(unix)]
        if let Some(mode) = f.unix_mode() {
            std::fs::set_permissions(&cible, std::os::unix::fs::PermissionsExt::from_mode(mode & 0o7777))?;
        }
    }
    Ok(())
}

fn compresser(source: &Path, ipa: &Path) -> Result<()> {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(ipa)?);
    let mut pile = vec![source.to_path_buf()];
    let mut fichiers = Vec::new();
    while let Some(d) = pile.pop() {
        for e in std::fs::read_dir(&d)? {
            let e = e?;
            let t = e.file_type()?;
            if t.is_dir() {
                pile.push(e.path());
            }
            fichiers.push((e.path(), t));
        }
    }
    fichiers.sort_by(|a, b| a.0.cmp(&b.0));
    for (chemin, t) in fichiers {
        let nom = chemin.strip_prefix(source)?.to_string_lossy().replace('\\', "/");
        #[cfg(unix)]
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::symlink_metadata(&chemin)?.permissions()) & 0o7777;
        #[cfg(not(unix))]
        let mode = if t.is_dir() { 0o755 } else { 0o644 };
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(mode);
        if t.is_dir() {
            zip.add_directory(format!("{nom}/"), options)?;
        } else if t.is_symlink() {
            zip.add_symlink(nom, std::fs::read_link(&chemin)?.to_string_lossy(), options)?;
        } else {
            zip.start_file(nom, options)?;
            zip.write_all(&std::fs::read(&chemin)?)?;
        }
    }
    zip.finish()?;
    Ok(())
}

/// Résultat d'une signature.
pub struct Signee {
    pub identifiant: String,
    pub equipe: String,
    pub iphones: usize,
}

const VPN: &str = "com.apple.developer.networking.networkextension";

/// Les droits d'un bundle, d'après son profil : ceux de WDA, plus le tunnel (et le trousseau commun à l'app et à son
/// extension) si le profil le permet.
fn droits(infos: &plist::Dictionary, equipe: &str, identifiant: &str) -> Result<String> {
    let permis = infos.get("Entitlements").and_then(|e| e.as_dictionary());
    let couvre = permis.and_then(|p| p.get("application-identifier")).and_then(|v| v.as_string()).is_none_or(|a| {
        let a = a.strip_prefix(&format!("{equipe}.")).unwrap_or(a);
        a == identifiant || a.strip_suffix('*').is_some_and(|d| identifiant.starts_with(d))
    });
    if !couvre {
        bail!("ce profil n'est pas celui de {identifiant}");
    }
    let tunnel = permis
        .and_then(|p| p.get(VPN))
        .and_then(|v| v.as_array())
        .is_some_and(|l| l.iter().any(|x| x.as_string() == Some("packet-tunnel-provider")));
    // le premier groupe est celui où l'app range ce qu'elle garde : le même pour l'app et son extension
    let (groupe, vpn) = if tunnel {
        let app = identifiant.strip_suffix(".extension").unwrap_or(identifiant);
        (app, format!("<key>{VPN}</key><array><string>packet-tunnel-provider</string></array>\n"))
    } else {
        ("*", String::new())
    };
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>application-identifier</key><string>{equipe}.{identifiant}</string>
<key>com.apple.developer.team-identifier</key><string>{equipe}</string>
<key>get-task-allow</key><true/>
<key>keychain-access-groups</key><array><string>{equipe}.{groupe}</string></array>
{vpn}</dict></plist>"#
    ))
}

fn equipe_du_profil(infos: &plist::Dictionary) -> Result<String> {
    infos
        .get("TeamIdentifier")
        .and_then(|t| t.as_array())
        .and_then(|t| t.first())
        .and_then(|t| t.as_string())
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("profil sans équipe"))
}

fn identifiant_du_bundle(bundle: &Path) -> Result<String> {
    let info: plist::Value = plist::from_file(bundle.join("Info.plist"))?;
    info.as_dictionary()
        .and_then(|d| d.get("CFBundleIdentifier"))
        .and_then(|v| v.as_string())
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("Info.plist sans identifiant"))
}

fn contient(ou: &[u8], quoi: &[u8]) -> bool {
    ou.windows(quoi.len()).any(|f| f == quoi)
}

/// Re-signe une IPA (ex. WDA) : nouveau profil embarqué, droits tirés du profil, certificat de scx.
pub fn signer_ipa(entree: &Path, sortie: &Path, identite: &Identite, profil: &[u8]) -> Result<Signee> {
    signer_ipa_et_extensions(entree, sortie, identite, profil, &[])
}

/// Pareil, avec des extensions qui ont chacune leur profil et leurs droits : (chemin dans l'app, profil), par exemple
/// (« PlugIns/TunnelExtension.appex », …).
pub fn signer_ipa_et_extensions(entree: &Path, sortie: &Path, identite: &Identite, profil: &[u8], extensions: &[(&str, &[u8])]) -> Result<Signee> {
    let infos = plist_du_profil(profil)?;
    let equipe = equipe_du_profil(&infos)?;
    let iphones = infos.get("ProvisionedDevices").and_then(|d| d.as_array()).map_or(0, |d| d.len());
    let travail = dossier_temporaire();
    let resultat = (|| -> Result<Signee> {
        let source = travail.join("source");
        extraire(entree, &source)?;
        let app = std::fs::read_dir(source.join("Payload"))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x == "app"))
            .ok_or_else(|| anyhow!("pas d'app dans l'IPA"))?;
        std::fs::write(app.join("embedded.mobileprovision"), profil)?;
        let identifiant = identifiant_du_bundle(&app)?;
        let mut reglages = SigningSettings::default();
        reglages.set_signing_key(&identite.cle, identite.certificat.clone());
        reglages.chain_apple_certificates();
        reglages.set_team_id_from_signing_certificate();
        reglages.set_entitlements_xml(SettingsScope::Main, droits(&infos, &equipe, &identifiant)?)?;
        let mut attendus = Vec::new();
        for (chemin, profil) in extensions {
            let bundle = app.join(chemin);
            let infos = plist_du_profil(profil)?;
            if equipe_du_profil(&infos)? != equipe {
                bail!("le profil de {chemin} est d'une autre équipe");
            }
            std::fs::write(bundle.join("embedded.mobileprovision"), profil).with_context(|| format!("{chemin} absent de l'app"))?;
            let identifiant = identifiant_du_bundle(&bundle)?;
            let siens = droits(&infos, &equipe, &identifiant)?;
            // sous Windows, le chemin s'y compare avec des « \\ »
            for c in [(*chemin).to_owned(), chemin.replace('/', "\\")] {
                reglages.set_entitlements_xml(SettingsScope::Path(c), siens.clone())?;
            }
            attendus.push((*chemin, format!("<string>{equipe}.{identifiant}</string>")));
        }
        let signe = travail.join("signe");
        let destination = signe.join("Payload").join(app.file_name().unwrap());
        std::fs::create_dir_all(destination.parent().unwrap())?;
        // Les frameworks et le .xctest sont des bundles à part : chacun signé comme tel (Info.plist lié,
        // ressources scellées), sinon iOS refuse l'installation.
        let premiere = travail.join("premiere").join(app.file_name().unwrap());
        std::fs::create_dir_all(premiere.parent().unwrap())?;
        let mut signataire = BundleSigner::new_from_path(&app)?;
        signataire.collect_nested_bundles()?;
        signataire.write_signed_bundle(&premiere, &reglages)?;
        // Seconde passe : à la première, l'app est scellée avant que les signatures des frameworks et du .xctest
        // (leur _CodeSignature/CodeResources) existent ; iOS les voit alors comme des fichiers ajoutés et refuse
        // l'installation (0xe8008017). Re-signée, l'app les scelle.
        let mut signataire = BundleSigner::new_from_path(&premiere)?;
        signataire.collect_nested_bundles()?;
        signataire.write_signed_bundle(&destination, &reglages)?;
        // sans ses droits, une extension s'installe mais plante dès qu'iOS l'ouvre
        for (chemin, marque) in attendus {
            let bundle = destination.join(chemin);
            let info: plist::Value = plist::from_file(bundle.join("Info.plist"))?;
            let nom = info.as_dictionary().and_then(|d| d.get("CFBundleExecutable")).and_then(|v| v.as_string()).context("extension sans exécutable")?;
            if !contient(&std::fs::read(bundle.join(nom))?, marque.as_bytes()) {
                bail!("{chemin} : signé sans ses droits");
            }
        }
        compresser(&signe, sortie)?;
        Ok(Signee { identifiant, equipe: equipe.clone(), iphones })
    })();
    let _ = std::fs::remove_dir_all(&travail);
    resultat
}

/// L'extension, dans l'app du tunnel (wda/tunnel/construire.sh).
pub const EXTENSION_TUNNEL: &str = "PlugIns/TunnelExtension.appex";

/// Signe l'app du tunnel et son extension avec leurs deux profils, rangés dans `dossier`.
pub fn signer_tunnel(entree: &Path, sortie: &Path, dossier: &Path) -> Result<Signee> {
    let profil = |f: &str| std::fs::read(dossier.join(f)).with_context(|| format!("{f} absent : « scx apple tunnel »"));
    let (app, extension) = (profil("tunnel.mobileprovision")?, profil("tunnel-extension.mobileprovision")?);
    signer_ipa_et_extensions(entree, sortie, &Identite::charger(dossier)?, &app, &[(EXTENSION_TUNNEL, &extension)])
}

/// Les UDID du profil embarqué dans une IPA (les iPhones sur lesquels elle s'installe).
pub fn iphones_du_profil_ipa(ipa: &Path) -> Result<Vec<String>> {
    Ok(infos_profil_ipa(ipa)?.iphones)
}

/// Le profil embarqué dans une IPA : iPhones couverts, fin de validité (secondes Unix) et équipe.
pub struct InfosProfil {
    pub iphones: Vec<String>,
    pub expire: Option<i64>,
    pub equipe: Option<String>,
}

pub fn infos_profil_ipa(ipa: &Path) -> Result<InfosProfil> {
    let infos = plist_du_profil(&profil_embarque(ipa)?)?;
    let iphones = infos
        .get("ProvisionedDevices")
        .and_then(|d| d.as_array())
        .map(|d| d.iter().filter_map(|u| u.as_string().map(str::to_owned)).collect())
        .unwrap_or_default();
    let expire = infos.get("ExpirationDate").and_then(|d| d.as_date()).and_then(|d| {
        std::time::SystemTime::from(d).duration_since(std::time::UNIX_EPOCH).ok().map(|x| x.as_secs() as i64)
    });
    let equipe = infos.get("TeamName").and_then(|v| v.as_string()).map(str::to_owned);
    Ok(InfosProfil { iphones, expire, equipe })
}
