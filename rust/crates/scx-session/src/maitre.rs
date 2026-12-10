//! Le mode maître (`Maitre` de la V1) : ce qui est fait sur cet iPhone est rejoué sur les sessions suiveuses. Les
//! positions sont en fractions d'écran : elles valent pour tous les modèles. Une file par suiveur : un iPhone lent ne
//! retarde pas les autres, et les gestes en attente partent groupés, dans l'ordre.

use crate::session::journal;
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

/// La taille de chaque file : au-delà, les ordres sont perdus (suiveur débranché) plutôt que gardés sans fin.
const FILE_MAX: usize = 2000;

pub type Ordre = (String, Value);

#[derive(Default)]
pub struct Maitre {
    files: Mutex<Vec<(String, mpsc::Sender<Ordre>)>>,
}

/// L'adresse d'une session : « hote:port » devient « http://hote:port » (comme `adresse_session`).
pub fn adresse_session(texte: &str) -> String {
    let t = texte.trim().trim_end_matches('/');
    if t.contains("://") { t.to_owned() } else { format!("http://{t}") }
}

impl Maitre {
    /// Remplace les suiveurs ; les anciennes files s'arrêtent après leurs ordres en cours.
    pub fn regler(&self, adresses: &[String]) {
        let mut f = self.files.lock().unwrap();
        f.clear(); // fermer l'émetteur arrête la tâche du suiveur
        for a in adresses {
            let (tx, rx) = mpsc::channel(FILE_MAX);
            tokio::spawn(suiveur(a.clone(), rx));
            f.push((a.clone(), tx));
        }
    }

    pub fn suiveurs(&self) -> Vec<String> {
        self.files.lock().unwrap().iter().map(|(a, _)| a.clone()).collect()
    }

    pub fn pousser(&self, chemin: &str, corps: &Value) {
        for (_, tx) in self.files.lock().unwrap().iter() {
            let _ = tx.try_send((chemin.to_owned(), corps.clone()));
        }
    }
}

/// Un ordre et, si ce sont des gestes (/hid), tous ceux qui attendent derrière lui, en une requête. Le premier
/// ordre qui n'est pas un geste est rendu à part, pour partir juste après.
pub fn regrouper(premier: Ordre, rx: &mut mpsc::Receiver<Ordre>) -> (Ordre, Option<Ordre>) {
    if premier.0 != "/hid" {
        return (premier, None);
    }
    let mut ordres: Vec<Value> = premier.1["ordres"].as_array().cloned().unwrap_or_default();
    let mut reste = None;
    while let Ok(suivant) = rx.try_recv() {
        if suivant.0 != "/hid" {
            reste = Some(suivant);
            break;
        }
        ordres.extend(suivant.1["ordres"].as_array().cloned().unwrap_or_default());
    }
    (("/hid".to_owned(), json!({"ordres": ordres})), reste)
}

async fn suiveur(adresse: String, mut rx: mpsc::Receiver<Ordre>) {
    let mut en_attente: Option<Ordre> = None;
    loop {
        let premier = match en_attente.take() {
            Some(o) => o,
            None => match rx.recv().await {
                Some(o) => o,
                None => return,
            },
        };
        let ((chemin, corps), reste) = regrouper(premier, &mut rx);
        en_attente = reste;
        if let Err(e) = appel_session(&adresse, &chemin, Some(&corps), Duration::from_secs(10)).await {
            journal(&format!("maître : {adresse}{chemin} : {e:#}"));
        }
    }
}

/// Une requête à une autre session (adresse : http://hote:port, éventuellement avec ?jeton=…). L'en-tête Origin
/// est celui de la session visée : elle n'accepte les ordres que de sa propre page.
pub async fn appel_session(adresse: &str, chemin: &str, corps: Option<&Value>, delai: Duration) -> Result<Value> {
    let reste = adresse.strip_prefix("http://").ok_or_else(|| anyhow!("{adresse} : seulement http:// (une session de la ferme)"))?;
    let (hote, requete) = match reste.split_once('?') {
        Some((h, q)) => (h.trim_end_matches('/'), format!("?{q}")),
        None => (reste.trim_end_matches('/'), String::new()),
    };
    let travail = async {
        let mut c = tokio::net::TcpStream::connect(hote).await?;
        let octets = corps.map(|c| c.to_string()).unwrap_or_default();
        let methode = if corps.is_some() { "POST" } else { "GET" };
        let tete = format!(
            "{methode} {chemin}{requete} HTTP/1.1\r\nHost: {hote}\r\nOrigin: http://{hote}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            octets.len()
        );
        c.write_all(tete.as_bytes()).await?;
        c.write_all(octets.as_bytes()).await?;
        let mut rep = Vec::new();
        c.read_to_end(&mut rep).await?;
        let i = rep.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| anyhow!("réponse HTTP vide"))?;
        let code: u16 = String::from_utf8_lossy(&rep[..i]).split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        let v: Value = serde_json::from_slice(&rep[i + 4..]).unwrap_or(json!({}));
        if !(200..300).contains(&code) {
            bail!("HTTP {code} {}", v["erreur"].as_str().unwrap_or(""));
        }
        Ok(v)
    };
    tokio::time::timeout(delai, travail).await.map_err(|_| anyhow!("pas de réponse en {} s", delai.as_secs()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hid(n: i64) -> Ordre {
        ("/hid".into(), json!({"ordres": [{"op": "m", "x": n, "y": 0}]}))
    }

    #[test]
    fn gestes_groupes_dans_l_ordre() {
        let (tx, mut rx) = mpsc::channel(10);
        tx.try_send(hid(2)).unwrap();
        tx.try_send(hid(3)).unwrap();
        tx.try_send(("/bouton".into(), json!({"nom": "accueil"}))).unwrap();
        tx.try_send(hid(4)).unwrap();
        let ((c, corps), reste) = regrouper(hid(1), &mut rx);
        assert_eq!(c, "/hid");
        let xs: Vec<i64> = corps["ordres"].as_array().unwrap().iter().map(|o| o["x"].as_i64().unwrap()).collect();
        assert_eq!(xs, [1, 2, 3]);
        assert_eq!(reste.unwrap().0, "/bouton", "le bouton part juste après, avant le geste suivant");
        let (o, reste) = regrouper(("/texte".into(), json!({"texte": "a"})), &mut rx);
        assert_eq!(o.0, "/texte");
        assert!(reste.is_none());
        assert_eq!(rx.try_recv().unwrap().1["ordres"][0]["x"], 4, "un ordre qui n'est pas un geste ne vide pas la file");
    }

    #[test]
    fn adresses() {
        assert_eq!(adresse_session(" 127.0.0.1:8703/ "), "http://127.0.0.1:8703");
        assert_eq!(adresse_session("http://h:1?jeton=x"), "http://h:1?jeton=x");
    }

    /// Une fausse session suiveuse : chaque requête reçue part dans le canal.
    async fn fausse_session() -> (String, mpsc::UnboundedReceiver<String>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let adresse = format!("127.0.0.1:{}", l.local_addr().unwrap().port());
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let (mut c, _) = l.accept().await.unwrap();
                let mut tampon = vec![0u8; 65536];
                let mut lu = Vec::new();
                loop {
                    let n = c.read(&mut tampon).await.unwrap();
                    lu.extend_from_slice(&tampon[..n]);
                    let t = String::from_utf8_lossy(&lu).into_owned();
                    if let Some(i) = t.find("\r\n\r\n") {
                        let n: usize = t.lines().find_map(|l| l.strip_prefix("Content-Length: ")).and_then(|v| v.parse().ok()).unwrap_or(0);
                        if lu.len() >= i + 4 + n {
                            break;
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(30)).await; // une session lente : les gestes s'accumulent
                let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}").await;
                let _ = tx.send(String::from_utf8_lossy(&lu).into_owned());
            }
        });
        (adresse, rx)
    }

    #[tokio::test]
    async fn rejoue_sur_les_suiveurs() {
        let (a, mut recues) = fausse_session().await;
        let m = Maitre::default();
        m.regler(&[adresse_session(&format!("{a}?jeton=j"))]);
        assert_eq!(m.suiveurs(), [format!("http://{a}?jeton=j")]);
        for n in 0..5 {
            m.pousser("/hid", &json!({"ordres": [{"op": "m", "x": n, "y": 0}]}));
        }
        m.pousser("/bouton", &json!({"nom": "accueil"}));
        let mut gestes = Vec::new();
        let mut boutons = 0;
        while gestes.len() < 5 || boutons == 0 {
            let r = tokio::time::timeout(Duration::from_secs(5), recues.recv()).await.unwrap().unwrap();
            assert!(r.contains("?jeton=j HTTP/1.1"), "{r}");
            assert!(r.contains(&format!("Origin: http://{a}")));
            let corps: Value = serde_json::from_str(&r[r.find("\r\n\r\n").unwrap() + 4..]).unwrap();
            if r.starts_with("POST /hid") {
                assert_eq!(boutons, 0, "le bouton part après les gestes poussés avant lui");
                gestes.extend(corps["ordres"].as_array().unwrap().iter().map(|o| o["x"].as_i64().unwrap()));
            } else {
                assert!(r.starts_with("POST /bouton"));
                boutons += 1;
            }
        }
        assert_eq!(gestes, [0, 1, 2, 3, 4]);
        m.regler(&[]);
        assert!(m.suiveurs().is_empty());
    }
}
