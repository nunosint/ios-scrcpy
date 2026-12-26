//! Recherche publique de l'App Store français (itunes.apple.com) : ni compte ni clé.

use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::time::Duration;

async fn demander(chemin: &str, requete: &[(&str, &str)]) -> Result<Vec<Value>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let http = reqwest::Client::builder().timeout(Duration::from_secs(12)).user_agent("scx").build()?;
    let r = http.get(format!("https://itunes.apple.com/{chemin}")).query(requete).query(&[("country", "fr"), ("entity", "software")]).send().await?;
    if !r.status().is_success() {
        bail!("App Store : HTTP {}", r.status().as_u16());
    }
    Ok(lire(&r.json().await?))
}

fn lire(v: &Value) -> Vec<Value> {
    let app = |a: &Value| Some(json!({"nom": a["trackName"].as_str()?, "id": a["trackId"].as_u64()?, "bundle": a["bundleId"].as_str()?, "editeur": a["sellerName"], "prix": a["formattedPrice"]}));
    v["results"].as_array().into_iter().flatten().filter_map(app).collect()
}

/// Par nom, ou par lien de l'App Store (« …/id123456 »).
pub async fn chercher(terme: &str) -> Result<Vec<Value>> {
    let terme = terme.trim();
    if terme.is_empty() {
        return Ok(vec![]);
    }
    match numero(terme) {
        Some(id) => demander("lookup", &[("id", id)]).await,
        None => demander("search", &[("term", terme), ("limit", "12")]).await,
    }
}

fn numero(terme: &str) -> Option<&str> {
    let suite = &terme[terme.find("/id")? + 3..];
    let fin = suite.find(|c: char| !c.is_ascii_digit()).unwrap_or(suite.len());
    (fin > 0 && terme.contains("apple.com")).then(|| &suite[..fin])
}

/// Les apps de l'App Store parmi ces identifiants ; les autres (installées autrement) sont laissées de côté.
pub async fn par_bundles(bundles: &[String]) -> Result<Vec<Value>> {
    let mut l = Vec::new();
    for b in bundles.chunks(50) {
        l.extend(demander("lookup", &[("bundleId", &b.join(","))]).await?);
    }
    l.sort_by_key(|a| a["nom"].as_str().unwrap_or_default().to_lowercase());
    Ok(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lien_et_reponse() {
        assert_eq!(numero("https://apps.apple.com/fr/app/notes/id1110145109?l=fr"), Some("1110145109"));
        assert_eq!(numero("banque /id"), None);
        let v = lire(&json!({"results": [{"trackName": "Notes", "trackId": 5, "bundleId": "com.n", "sellerName": "N"}, {"trackName": "sans bundle"}]}));
        assert_eq!((v.len(), &v[0]["bundle"]), (1, &json!("com.n")));
    }
}
