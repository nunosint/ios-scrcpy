//! Les rapports de plantage gardés par l'iPhone (`scx plantages`). Lecture seule : rien n'est effacé sur l'iPhone.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Local};
use idevice::IdeviceService;
use idevice::afc::AfcClient;
use idevice::crashreportcopymobile::{CrashReportCopyMobileClient, flush_reports};
use idevice::provider::IdeviceProvider;

#[derive(Debug, Clone, PartialEq)]
pub struct Rapport {
    pub chemin: String,
    pub taille: u64,
    /// secondes depuis 1970
    pub date: i64,
}

/// Dossiers parcourus sous la racine des rapports (Retired, DiagnosticLogs…).
const PROFONDEUR: usize = 4;

async fn parcourir(afc: &mut AfcClient) -> Result<Vec<Rapport>> {
    let mut a_voir = vec![(String::new(), 0)];
    let mut rapports = Vec::new();
    while let Some((dossier, niveau)) = a_voir.pop() {
        let noms = match afc.list_dir(if dossier.is_empty() { "/" } else { dossier.as_str() }).await {
            Ok(n) => n,
            Err(e) if dossier.is_empty() => return Err(anyhow!(e).context("rapports de plantage illisibles")),
            Err(_) => continue,
        };
        for nom in noms.into_iter().filter(|n| n != "." && n != "..") {
            let chemin = format!("{dossier}/{nom}");
            let Ok(i) = afc.get_file_info_raw(chemin.clone()).await else { continue };
            match i.get("st_ifmt").map(String::as_str) {
                Some("S_IFDIR") if niveau < PROFONDEUR => a_voir.push((chemin, niveau + 1)),
                Some("S_IFREG") => rapports.push(Rapport {
                    chemin,
                    taille: i.get("st_size").and_then(|t| t.parse().ok()).unwrap_or(0),
                    date: i.get("st_mtime").and_then(|t| t.parse::<i64>().ok()).unwrap_or(0) / 1_000_000_000,
                }),
                _ => {}
            }
        }
    }
    Ok(rapports)
}

/// Les rapports dont le chemin contient le filtre (sans tenir compte de la casse), du plus récent au plus ancien.
pub fn choisir(mut rapports: Vec<Rapport>, filtre: Option<&str>) -> Vec<Rapport> {
    let filtre = filtre.unwrap_or("").to_lowercase();
    rapports.retain(|r| r.chemin.to_lowercase().contains(&filtre));
    rapports.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.chemin.cmp(&b.chemin)));
    rapports
}

pub fn ligne_rapport(r: &Rapport) -> String {
    let date = DateTime::from_timestamp(r.date, 0)
        .map(|d| d.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
    format!("  {date:<16}  {:>10}  {}", r.taille, r.chemin.trim_start_matches('/'))
}

/// Nom local d'un rapport : le chemin à plat, pour que deux dossiers ne s'écrasent pas.
pub fn nom_local(chemin: &str) -> String {
    chemin.trim_start_matches('/').replace(['/', '\\'], "_")
}

/// Liste les rapports de plantage ; avec un dossier, les y copie.
pub async fn plantages(provider: &dyn IdeviceProvider, filtre: Option<&str>, vers: Option<&Path>) -> Result<()> {
    // les rapports tout récents attendent d'être rangés : sans ça, ils manquent à la liste
    if !matches!(tokio::time::timeout(Duration::from_secs(20), flush_reports(provider)).await, Ok(Ok(()))) {
        eprintln!("les tout derniers rapports peuvent manquer (iOS ne les a pas encore rangés)");
    }
    let mut afc = CrashReportCopyMobileClient::connect(provider).await.context("rapports de plantage")?.to_afc_client();
    let rapports = choisir(parcourir(&mut afc).await?, filtre);
    if rapports.is_empty() {
        println!("Aucun rapport.");
        return Ok(());
    }
    let Some(vers) = vers else {
        for r in &rapports {
            println!("{}", ligne_rapport(r));
        }
        return Ok(());
    };
    std::fs::create_dir_all(vers).with_context(|| format!("{} : création impossible", vers.display()))?;
    let mut rates = 0;
    for r in &rapports {
        if let Err(e) = crate::supervision::recuperer(&mut afc, &r.chemin, Some(&vers.join(nom_local(&r.chemin)))).await {
            eprintln!("{} : {e:#}", r.chemin);
            rates += 1;
        }
    }
    println!("{} rapports copiés dans {}", rapports.len() - rates, vers.display());
    if rates > 0 {
        bail!("{rates} rapports pas copiés");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rapports_tries_et_filtres() {
        let r = |chemin: &str, date| Rapport { chemin: chemin.into(), taille: 10, date };
        let tous = vec![r("/Vieux.ips", 1), r("/Retired/WebDriverAgentRunner.ips", 3), r("/SpringBoard.ips", 2)];
        let noms = |f| choisir(tous.clone(), f).into_iter().map(|r| r.chemin).collect::<Vec<_>>();
        assert_eq!(noms(None), ["/Retired/WebDriverAgentRunner.ips", "/SpringBoard.ips", "/Vieux.ips"]);
        assert_eq!(noms(Some("webdriver")), ["/Retired/WebDriverAgentRunner.ips"]);
        assert!(noms(Some("absent")).is_empty());
    }

    #[test]
    fn noms_a_plat() {
        assert_eq!(nom_local("/Retired/a.ips"), "Retired_a.ips");
        assert_eq!(nom_local("/../../a.ips"), ".._.._a.ips");
        assert!(ligne_rapport(&Rapport { chemin: "/a.ips".into(), taille: 12, date: 1_797_000_000 }).ends_with("          12  a.ips"));
    }
}
