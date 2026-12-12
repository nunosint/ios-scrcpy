//! Essai sur un iPhone branché, en lecture seule : logos, journal en direct, fiche. Pas livré (examples/).
//! cargo run -q --release -p scx-session --example essai_tel -- <icones|journal|infos> [secondes]

use serde_json::Value;
use std::time::Duration;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let quoi = a.get(1).map(String::as_str).unwrap_or("infos");
    let tels = scx_device::lister().await?;
    let tel = tels.first().ok_or_else(|| anyhow::anyhow!("aucun iPhone branché"))?;
    let p = tel.provider();
    match quoi {
        "icones" => {
            let b: Vec<String> = ["com.apple.mobilesafari", "com.apple.MobileSMS", "com.apple.Preferences", "com.apple.camera"].map(String::from).into();
            let r = scx_session::outils::icones(&*p, &b).await?;
            for (k, v) in r.as_object().unwrap() {
                println!("{k} : {} octets base64", v.as_str().map_or(0, str::len));
            }
        }
        "journal" => {
            let sec: u64 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(8);
            let _ = scx_session::journal::lignes(&p, 0, 1);
            tokio::time::sleep(Duration::from_secs(sec)).await;
            let r = scx_session::journal::lignes(&p, 0, 6000);
            let lignes = r["lignes"].as_array().cloned().unwrap_or_default();
            println!("actif {} · erreur {} · {} lignes en {sec} s", r["actif"], r["erreur"], lignes.len());
            // processus les plus bavards, et ceux des filtres rapides (sans le contenu des messages)
            let mut n: std::collections::BTreeMap<String, usize> = Default::default();
            for l in &lignes {
                *n.entry(l[3].as_str().unwrap_or("").to_owned()).or_default() += 1;
            }
            let mut v: Vec<_> = n.into_iter().collect();
            v.sort_by(|x, y| y.1.cmp(&x.1));
            for (p, c) in v.iter().take(30) {
                println!("{c:6} {p}");
            }
            let prive = lignes.iter().filter(|l| l[7].as_str().unwrap_or("").contains("<private>")).count();
            println!("lignes avec <private> : {prive}");
        }
        _ => {
            let r: Value = scx_session::outils::infos(&*p).await?;
            for k in ["modele", "ios", "batterie_pct", "en_charge", "temperature", "wifi_bande", "wifi_canal", "operateur", "sim"] {
                println!("{k} : {}", r[k]);
            }
        }
    }
    Ok(())
}
