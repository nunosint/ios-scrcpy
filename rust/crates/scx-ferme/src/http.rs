//! HTTP minimal : appels aux sessions ios-scrcpy (sur 127.0.0.1) et petit serveur pour l'API de la ferme.
//! Pas de bibliothèque HTTP : quelques requêtes JSON par seconde, en HTTP/1.0, suffisent.

use anyhow::{Context, Result, anyhow, bail};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// Appelle une session : GET sans corps, POST avec. Renvoie le JSON de la réponse.
pub async fn appel_session(
    port: u16,
    jeton: &str,
    chemin: &str,
    corps: Option<&serde_json::Value>,
    delai: Duration,
) -> Result<serde_json::Value> {
    tokio::time::timeout(delai, async {
        let mut flux = TcpStream::connect(("127.0.0.1", port)).await?;
        let donnees = corps.map(|c| c.to_string()).unwrap_or_default();
        let entete = format!(
            "{} {chemin}?jeton={jeton} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            if corps.is_some() { "POST" } else { "GET" },
            donnees.len()
        );
        flux.write_all(entete.as_bytes()).await?;
        flux.write_all(donnees.as_bytes()).await?;
        let mut reponse = Vec::new();
        flux.read_to_end(&mut reponse).await?;
        let texte = String::from_utf8_lossy(&reponse);
        let (tete, corps) = texte.split_once("\r\n\r\n").ok_or_else(|| anyhow!("réponse coupée"))?;
        let code: u16 = tete.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        if code != 200 {
            bail!("HTTP {code}");
        }
        Ok(if corps.trim().is_empty() { serde_json::json!({}) } else { serde_json::from_str(corps)? })
    })
    .await
    .map_err(|_| anyhow!("pas de réponse en {} s", delai.as_secs()))?
}

/// POST à une session en gardant le code et le JSON de la réponse (pour remonter son message d'erreur).
pub async fn appel_session_code(port: u16, jeton: &str, chemin: &str, corps: &serde_json::Value, delai: Duration) -> Result<(u16, serde_json::Value)> {
    tokio::time::timeout(delai, async {
        let mut flux = TcpStream::connect(("127.0.0.1", port)).await?;
        let donnees = corps.to_string();
        let entete = format!(
            "POST {chemin}?jeton={jeton} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            donnees.len()
        );
        flux.write_all(entete.as_bytes()).await?;
        flux.write_all(donnees.as_bytes()).await?;
        let mut reponse = Vec::new();
        flux.read_to_end(&mut reponse).await?;
        let texte = String::from_utf8_lossy(&reponse);
        let (tete, corps) = texte.split_once("\r\n\r\n").ok_or_else(|| anyhow!("réponse coupée"))?;
        let code: u16 = tete.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        let v = serde_json::from_str(corps).unwrap_or_else(|_| serde_json::json!({"erreur": format!("HTTP {code}")}));
        Ok((code, v))
    })
    .await
    .map_err(|_| anyhow!("pas de réponse en {} s", delai.as_secs()))?
}

/// Appelle une session et rend la réponse brute (ex. /capture.png) : code, type, octets.
pub async fn appel_session_brut(port: u16, jeton: &str, chemin: &str, delai: Duration) -> Result<(u16, String, Vec<u8>)> {
    tokio::time::timeout(delai, async {
        let mut flux = TcpStream::connect(("127.0.0.1", port)).await?;
        let entete = format!(
            "GET {chemin}?jeton={jeton} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n\r\n"
        );
        flux.write_all(entete.as_bytes()).await?;
        let mut reponse = Vec::new();
        flux.read_to_end(&mut reponse).await?;
        let fin = reponse.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| anyhow!("réponse coupée"))?;
        let tete = String::from_utf8_lossy(&reponse[..fin]).into_owned();
        let code: u16 = tete.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        let type_ = tete
            .lines()
            .find_map(|l| l.split_once(':').filter(|(n, _)| n.trim().eq_ignore_ascii_case("content-type")).map(|(_, v)| v.trim().to_owned()))
            .unwrap_or_default();
        Ok((code, type_, reponse[fin + 4..].to_vec()))
    })
    .await
    .map_err(|_| anyhow!("pas de réponse en {} s", delai.as_secs()))?
}

/// Une requête reçue par l'API.
pub struct Requete {
    pub methode: String,
    pub chemin: String,
    pub jeton: String,
    /// Paramètre « tel » de l'adresse (GET)
    pub tel: String,
    pub corps: serde_json::Value,
}

/// Lit une requête (en-têtes + corps JSON de 2 Mo au plus : l'organisation d'un écran d'accueil dépasse 10 ko).
pub async fn lire_requete(flux: &mut TcpStream) -> Result<Requete> {
    let mut lecteur = BufReader::new(flux);
    let mut ligne = String::new();
    lecteur.read_line(&mut ligne).await?;
    let mut morceaux = ligne.split_whitespace();
    let methode = morceaux.next().unwrap_or_default().to_owned();
    let cible = morceaux.next().unwrap_or("/").to_owned();
    let mut longueur = 0usize;
    loop {
        let mut entete = String::new();
        if lecteur.read_line(&mut entete).await? == 0 || entete.trim().is_empty() {
            break;
        }
        if let Some((nom, valeur)) = entete.split_once(':')
            && nom.trim().eq_ignore_ascii_case("content-length")
        {
            longueur = valeur.trim().parse().unwrap_or(0).min(2_000_000);
        }
    }
    let mut corps = vec![0u8; longueur];
    lecteur.read_exact(&mut corps).await?;
    let (chemin, requete) = cible.split_once('?').unwrap_or((&cible, ""));
    let jeton = requete
        .split('&')
        .find_map(|p| p.strip_prefix("jeton="))
        .map(decoder)
        .unwrap_or_default();
    let tel = requete.split('&').find_map(|p| p.strip_prefix("tel=")).map(decoder).unwrap_or_default();
    let corps = if corps.is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_slice(&corps).context("JSON attendu")?
    };
    Ok(Requete { methode, chemin: chemin.to_owned(), jeton, tel, corps })
}

pub async fn repondre(flux: &mut TcpStream, code: u16, corps: &serde_json::Value) {
    let donnees = corps.to_string();
    let texte = match code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        409 => "Conflict",
        502 => "Bad Gateway",
        _ => "Not Found",
    };
    let reponse = format!(
        "HTTP/1.1 {code} {texte}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{donnees}",
        donnees.len()
    );
    let _ = flux.write_all(reponse.as_bytes()).await;
}

/// Réponse binaire (image) : 200 avec son type, ou l'erreur en JSON.
pub async fn repondre_octets(flux: &mut TcpStream, type_: &str, octets: &[u8]) {
    let tete = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {type_}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        octets.len()
    );
    let _ = flux.write_all(tete.as_bytes()).await;
    let _ = flux.write_all(octets).await;
}

/// Décodage des « %xx » et « + » d'une adresse.
fn decoder(texte: &str) -> String {
    let octets = texte.as_bytes();
    let mut sortie = Vec::with_capacity(octets.len());
    let mut i = 0;
    while i < octets.len() {
        match octets[i] {
            // deux chiffres hexadécimaux, lus sur les octets : un caractère non ASCII juste après « % » ne doit pas
            // couper la chaîne au milieu (panique), et « %+1 » n'est pas un code
            b'%' if i + 2 < octets.len() && octets[i + 1].is_ascii_hexdigit() && octets[i + 2].is_ascii_hexdigit() => {
                let hex = |o: u8| (o as char).to_digit(16).unwrap_or(0) as u8;
                sortie.push(hex(octets[i + 1]) << 4 | hex(octets[i + 2]));
                i += 3;
                continue;
            }
            b'+' => sortie.push(b' '),
            o => sortie.push(o),
        }
        i += 1;
    }
    String::from_utf8_lossy(&sortie).into_owned()
}

/// Écoute l'API ; chaque connexion est servie à part.
pub async fn ecouter(adresse: &str, port: u16) -> Result<TcpListener> {
    TcpListener::bind((adresse, port)).await.with_context(|| format!("port {port} déjà pris ?"))
}

/// Comparaison en temps constant (jetons).
pub fn egaux(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
