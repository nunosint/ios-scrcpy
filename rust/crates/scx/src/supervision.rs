//! Les commandes de supervision de la V1 (`--infos`, `--journal`, `--apps`, `--installer`, `--desinstaller`,
//! `--fermer`, `--envoyer`, `--recuperer`, `--fichiers`, `--activite`), par l'USB et idevice, sans Python.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use idevice::IdeviceService;
use idevice::afc::AfcClient;
use idevice::afc::opcode::AfcFopenMode;
use idevice::house_arrest::HouseArrestClient;
use idevice::installation_proxy::InstallationProxyClient;
use idevice::provider::IdeviceProvider;
use idevice::syslog_relay::SyslogRelayClient;
use serde_json::Value;

/// Un nombre JSON comme la V1 l'affiche : 128 et non 128.0.
fn nombre(v: &Value) -> String {
    match v.as_f64() {
        Some(f) if v.is_f64() && f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
        _ => v.to_string(),
    }
}

/// Une valeur de la fiche : oui/non, texte sans guillemets, nombres simples.
pub fn valeur_lisible(v: &Value) -> String {
    match v {
        Value::Bool(true) => "oui".into(),
        Value::Bool(false) => "non".into(),
        Value::String(s) => s.clone(),
        Value::Number(_) => nombre(v),
        autre => autre.to_string(),
    }
}

/// La fiche (réponse de `outils::infos` ou de /infos d'une session) en lignes « étiquette  valeur ».
pub fn lignes_infos(reponse: &Value) -> Vec<String> {
    let infos = &reponse["infos"];
    let etiquettes: Vec<(String, String)> = match reponse["etiquettes"].as_array() {
        Some(a) => a
            .iter()
            .filter_map(|p| Some((p[0].as_str()?.to_owned(), p[1].as_str()?.to_owned())))
            .collect(),
        None => scx_session::outils::ETIQUETTES.iter().map(|(k, e)| (k.to_string(), e.to_string())).collect(),
    };
    etiquettes
        .iter()
        .filter(|(cle, _)| !infos[cle.as_str()].is_null())
        .map(|(cle, etiquette)| format!("  {etiquette:<28} {}", valeur_lisible(&infos[cle.as_str()])))
        .collect()
}

/// Les apps ([bundle, nom, version]) en lignes « nom  version  bundle ».
pub fn lignes_apps(apps: &Value) -> Vec<String> {
    apps.as_array()
        .map(|a| {
            a.iter()
                .map(|x| {
                    let t = |i: usize| x[i].as_str().unwrap_or("");
                    format!("  {:<28} {:<10} {}", t(1), t(2), t(0))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// L'activité notée par les sessions, par jour et par rôle (14 derniers jours), comme `afficher_activite` de la V1.
pub fn lignes_activite(jours: &Value) -> Vec<String> {
    let Some(jours) = jours.as_object().filter(|j| !j.is_empty()) else {
        return vec!["Aucune activité notée.".into()];
    };
    let mut dates: Vec<&String> = jours.keys().collect();
    dates.sort();
    let debut = dates.len().saturating_sub(14);
    let mut lignes = Vec::new();
    for jour in &dates[debut..] {
        let Some(roles) = jours[*jour].as_object() else { continue };
        let mut noms: Vec<&String> = roles.keys().collect();
        noms.sort();
        for role in noms {
            let c = |k: &str| roles[role][k].as_u64().unwrap_or(0);
            lignes.push(format!(
                "{jour}  {role:<13} {:>6} touchers  {:>4} boutons  {:>4} textes  {:>5} min regardées",
                c("touchers"),
                c("boutons"),
                c("textes"),
                c("secondes") / 60
            ));
        }
    }
    lignes
}

/// Le fichier d'activité de la session de cet iPhone (même que la V1).
pub fn fichier_activite(udid: &str) -> PathBuf {
    scx_session::session::dossier_config().join(format!("activite-{udid}.json"))
}

pub fn lire_activite(udid: &str) -> Value {
    std::fs::read(fichier_activite(udid))
        .ok()
        .and_then(|t| serde_json::from_slice(&t).ok())
        .unwrap_or(Value::Object(Default::default()))
}

/// Écrit sur la sortie ; une sortie fermée (`| head`) arrête proprement.
fn sortir(ligne: &str) -> bool {
    let mut s = std::io::stdout().lock();
    writeln!(s, "{ligne}").and_then(|_| s.flush()).is_ok()
}

/// Le journal système en direct (syslog_relay), filtré sans tenir compte de la casse. Jusqu'à Ctrl+C.
pub async fn journal(provider: &dyn IdeviceProvider, filtre: Option<&str>) -> Result<()> {
    let mut relais = SyslogRelayClient::connect(provider).await.context("journal système (syslog_relay)")?;
    let filtre = filtre.map(str::to_lowercase).filter(|f| !f.is_empty());
    loop {
        let ligne = tokio::select! {
            _ = tokio::signal::ctrl_c() => return Ok(()),
            l = relais.next() => l.context("journal coupé")?,
        };
        let ligne = ligne.trim_end_matches(['\0', '\n', '\r', ' ']);
        if garder_ligne(ligne, filtre.as_deref()) && !sortir(ligne) {
            return Ok(());
        }
    }
}

pub fn garder_ligne(ligne: &str, filtre_minuscule: Option<&str>) -> bool {
    match filtre_minuscule {
        None => true,
        Some(f) => ligne.to_lowercase().contains(f),
    }
}

pub async fn installer(provider: &dyn IdeviceProvider, ipa: &Path) -> Result<()> {
    if !ipa.is_file() {
        bail!("{} introuvable", ipa.display());
    }
    idevice::utils::installation::install_package_with_callback(
        provider,
        ipa,
        None,
        |(pourcent, _)| async move {
            eprint!("\r  installation : {pourcent:>3} %");
        },
        (),
    )
    .await
    .with_context(|| format!("installation de {}", ipa.display()))?;
    eprintln!();
    Ok(())
}

pub async fn desinstaller(provider: &dyn IdeviceProvider, bundle: &str) -> Result<()> {
    let mut proxy = InstallationProxyClient::connect(provider).await?;
    let existe = proxy.get_apps(None, Some(vec![bundle.to_owned()])).await?.contains_key(bundle);
    if !existe {
        bail!("app introuvable : {bundle}");
    }
    proxy.uninstall(bundle, None).await.with_context(|| format!("désinstallation de {bundle}"))?;
    Ok(())
}

/// Le dossier de l'iPhone : l'espace média partagé (AFC), ou le conteneur d'une app (house_arrest).
pub async fn dossier(provider: &dyn IdeviceProvider, bundle: Option<&str>) -> Result<AfcClient> {
    let Some(bundle) = bundle else {
        return Ok(AfcClient::connect(provider).await.context("AFC")?);
    };
    // Le conteneur entier pour une app de développement ; seulement Documents pour une app qui partage ses fichiers.
    let conteneur = HouseArrestClient::connect(provider).await.context("house_arrest")?.vend_container(bundle).await;
    match conteneur {
        Ok(afc) => Ok(afc),
        Err(e) => HouseArrestClient::connect(provider)
            .await?
            .vend_documents(bundle)
            .await
            .map_err(|_| anyhow!("dossier de {bundle} inaccessible ({e}) : app absente, ou qui ne partage pas ses fichiers")),
    }
}

/// Où va un fichier déposé sans dossier précisé (comme la V1) : Documents de l'app, sinon la pellicule pour une
/// photo ou vidéo, sinon /Downloads.
pub fn dossier_par_defaut(nom: &str, bundle: Option<&str>) -> &'static str {
    if bundle.is_some() {
        return "Documents";
    }
    let ext = Path::new(nom).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if ["jpg", "jpeg", "png", "heic", "mov", "mp4", "m4v", "gif"].contains(&ext.as_str()) { "/DCIM/100APPLE" } else { "/Downloads" }
}

/// Dépose un fichier, par morceaux de 1 Mo. Rend le chemin sur l'iPhone.
pub async fn envoyer(afc: &mut AfcClient, local: &Path, bundle: Option<&str>, dossier: Option<&str>) -> Result<String> {
    use tokio::io::AsyncReadExt;
    let nom = local.file_name().and_then(|n| n.to_str()).ok_or_else(|| anyhow!("{} : nom de fichier invalide", local.display()))?;
    let dossier = dossier.unwrap_or_else(|| dossier_par_defaut(nom, bundle)).trim_end_matches('/');
    let mut f = tokio::fs::File::open(local).await.with_context(|| format!("{} illisible", local.display()))?;
    if !dossier.is_empty() {
        let _ = afc.mk_dir(dossier).await; // déjà là le plus souvent
    }
    let distant = format!("{dossier}/{nom}");
    let mut poignee = afc.open(distant.clone(), AfcFopenMode::WrOnly).await.with_context(|| format!("ouverture de {distant}"))?;
    let mut bloc = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut bloc).await?;
        if n == 0 {
            break;
        }
        poignee.write_entire(&bloc[..n]).await.context("écriture sur l'iPhone")?;
    }
    poignee.close().await?;
    Ok(distant)
}

/// Où écrire un fichier récupéré : `local` s'il est donné et n'est pas un dossier, sinon le nom d'origine dedans.
pub fn cible_locale(distant: &str, local: Option<&Path>) -> PathBuf {
    let nom = distant.trim_end_matches('/').rsplit('/').next().unwrap_or("fichier");
    match local {
        Some(l) if !l.is_dir() => l.to_path_buf(),
        Some(l) => l.join(nom),
        None => PathBuf::from(nom),
    }
}

/// Récupère un fichier de l'iPhone ; rend (chemin local, octets).
pub async fn recuperer(afc: &mut AfcClient, distant: &str, local: Option<&Path>) -> Result<(PathBuf, u64)> {
    use tokio::io::AsyncWriteExt;
    let cible = cible_locale(distant, local);
    let mut poignee = afc.open(distant.to_owned(), AfcFopenMode::RdOnly).await.with_context(|| format!("{distant} introuvable"))?;
    let mut f = tokio::fs::File::create(&cible).await.with_context(|| format!("{} : écriture impossible", cible.display()))?;
    let mut octets = 0u64;
    loop {
        let bloc = poignee.read_n(1 << 20).await.context("lecture sur l'iPhone")?;
        if bloc.is_empty() {
            break;
        }
        f.write_all(&bloc).await?;
        octets += bloc.len() as u64;
    }
    f.flush().await?;
    poignee.close().await?;
    Ok((std::path::absolute(&cible).unwrap_or(cible), octets))
}

/// Un élément d'un dossier de l'iPhone.
pub struct Entree {
    pub nom: String,
    pub dossier: bool,
    pub taille: u64,
}

/// Le contenu d'un dossier (400 au plus, triés), comme la V1.
pub async fn lister(afc: &mut AfcClient, dossier: Option<&str>, bundle: Option<&str>) -> Result<Vec<Entree>> {
    let dossier = dossier.filter(|d| !d.is_empty()).unwrap_or(if bundle.is_some() { "Documents" } else { "/" });
    let mut noms: Vec<String> =
        afc.list_dir(dossier).await.with_context(|| format!("{dossier} illisible"))?.into_iter().filter(|n| n != "." && n != "..").collect();
    noms.sort();
    noms.truncate(400);
    let base = dossier.trim_end_matches('/');
    let mut entrees = Vec::new();
    for nom in noms {
        let (est_dossier, taille) = match afc.get_file_info_raw(format!("{base}/{nom}")).await {
            Ok(i) => (
                i.get("st_ifmt").is_some_and(|t| t == "S_IFDIR"),
                i.get("st_size").and_then(|t| t.parse().ok()).unwrap_or(0),
            ),
            Err(_) => (false, 0),
        };
        entrees.push(Entree { nom, dossier: est_dossier, taille });
    }
    Ok(entrees)
}

pub fn ligne_entree(e: &Entree) -> String {
    if e.dossier { format!("  {:>10}  {}", "[dossier]", e.nom) } else { format!("  {:>10}  {}", e.taille, e.nom) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fiche_lisible() {
        let r = json!({"infos": {"nom": "iPhone01", "en_charge": true, "branche": false, "stockage_total_go": 128.0,
            "stockage_libre_go": 45.3, "cycles": 312, "operateur": null},
            "etiquettes": [["nom", "Nom"], ["en_charge", "En charge"], ["branche", "Branché"],
                ["stockage_total_go", "Stockage total (Go)"], ["stockage_libre_go", "Stockage libre (Go)"],
                ["cycles", "Cycles de charge"], ["operateur", "Opérateur"], ["absent", "Absent"]]});
        let l = lignes_infos(&r);
        assert_eq!(l.len(), 6, "{l:?}"); // ni null, ni clef absente
        assert_eq!(l[0], format!("  {:<28} iPhone01", "Nom"));
        assert!(l[1].ends_with(" oui") && l[2].ends_with(" non"));
        assert!(l[3].ends_with(" 128"), "{}", l[3]);
        assert!(l[4].ends_with(" 45.3"));
        assert!(l[5].ends_with(" 312"));
    }

    #[test]
    fn fiche_sans_etiquettes_prend_celles_de_la_session() {
        let l = lignes_infos(&json!({"infos": {"ios": "27.2.1 (24C101)"}}));
        assert_eq!(l, vec![format!("  {:<28} 27.2.1 (24C101)", "iOS")]);
    }

    #[test]
    fn liste_des_apps() {
        let l = lignes_apps(&json!([["com.apple.calculator", "Calculette", "1.0"], ["x.y", "", ""]]));
        assert_eq!(l[0], format!("  {:<28} {:<10} com.apple.calculator", "Calculette", "1.0"));
        assert_eq!(l.len(), 2);
        assert!(lignes_apps(&json!({})).is_empty());
    }

    #[test]
    fn activite_comme_la_v1() {
        assert_eq!(lignes_activite(&json!({})), vec!["Aucune activité notée."]);
        let mut jours = serde_json::Map::new();
        for j in 1..=20 {
            jours.insert(format!("2026-11-{j:02}"), json!({"proprietaire": {"touchers": j}}));
        }
        jours.insert("2026-12-01".into(), json!({"equipe": {"boutons": 2}, "proprietaire": {"touchers": 7, "textes": 1, "secondes": 125}}));
        let l = lignes_activite(&Value::Object(jours));
        assert_eq!(l.len(), 15); // 14 jours, deux rôles le dernier
        assert!(l[0].starts_with("2026-11-08  proprietaire"));
        assert_eq!(
            l[13],
            format!("2026-12-01  {:<13} {:>6} touchers  {:>4} boutons  {:>4} textes  {:>5} min regardées", "equipe", 0, 2, 0, 0)
        );
        assert!(l[14].ends_with(&format!("{:>4} textes  {:>5} min regardées", 1, 2)));
    }

    #[test]
    fn filtre_du_journal() {
        assert!(garder_ligne("Dec 10 SpringBoard[42] <Notice>: x", None));
        assert!(garder_ligne("Dec 10 SpringBoard[42] <Notice>: x", Some("springboard")));
        assert!(!garder_ligne("Dec 10 kernel[0]: x", Some("springboard")));
    }

    #[test]
    fn dossiers_de_depot() {
        assert_eq!(dossier_par_defaut("photo.JPG", None), "/DCIM/100APPLE");
        assert_eq!(dossier_par_defaut("notes.txt", None), "/Downloads");
        assert_eq!(dossier_par_defaut("photo.jpg", Some("com.x")), "Documents");
    }

    #[test]
    fn fichier_recupere() {
        assert_eq!(cible_locale("/Downloads/a.txt", None), PathBuf::from("a.txt"));
        let d = std::env::temp_dir();
        assert_eq!(cible_locale("/Downloads/a.txt", Some(&d)), d.join("a.txt"));
        assert_eq!(cible_locale("/Downloads/a.txt", Some(Path::new("/nulle/part/b.txt"))), PathBuf::from("/nulle/part/b.txt"));
    }

    #[test]
    fn lignes_de_fichiers() {
        assert_eq!(ligne_entree(&Entree { nom: "DCIM".into(), dossier: true, taille: 0 }), "   [dossier]  DCIM");
        assert_eq!(ligne_entree(&Entree { nom: "a.txt".into(), dossier: false, taille: 12 }), "          12  a.txt");
    }
}
