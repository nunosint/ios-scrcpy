//! Le code de l'iPhone tapé sans câble : WDA, lancé par Xcode à travers le Wi-Fi, répond sur le réseau local. Les
//! touches et le nombre de chiffres saisis viennent d'iOS lui-même : rien n'est tapé hors d'une demande de code vide.

use crate::wda::Wda;
use anyhow::{Result, anyhow, bail};
use idevice::{Idevice, IdeviceError, pairing_file::PairingFile, provider::IdeviceProvider};
use std::{collections::HashMap, future::Future, net::Ipv4Addr, pin::Pin, sync::Arc, time::Duration};

#[derive(Debug)]
struct Reseau(Ipv4Addr);

impl IdeviceProvider for Reseau {
    fn connect(&self, port: u16) -> Pin<Box<dyn Future<Output = Result<Idevice, IdeviceError>> + Send>> {
        let a = self.0;
        Box::pin(async move { Ok(Idevice::new(Box::new(tokio::net::TcpStream::connect((a, port)).await?), "scx")) })
    }

    fn label(&self) -> &str {
        "scx"
    }

    fn get_pairing_file(&self) -> Pin<Box<dyn Future<Output = Result<PairingFile, IdeviceError>> + Send>> {
        Box::pin(async { Err(IdeviceError::NoEstablishedConnection) })
    }
}

/// Ce que l'écran montre d'une demande de code.
#[derive(Debug, Default, PartialEq)]
struct Demande {
    /// chiffre → milieu de la touche, en points
    touches: HashMap<char, (f64, f64)>,
    /// (saisis, attendus) ; attendus absent pour un code de longueur libre
    champ: Option<(usize, Option<usize>)>,
}

fn attribut<'a>(balise: &'a str, nom: &str) -> Option<&'a str> {
    let debut = balise.find(&format!(" {nom}=\""))? + nom.len() + 3;
    balise[debut..].split('"').next()
}

fn lire(source: &str) -> Demande {
    let mut d = Demande::default();
    for b in source.split('<').filter(|b| b.starts_with("XCUIElementType")) {
        if attribut(b, "visible") != Some("true") {
            continue;
        }
        let label = attribut(b, "label").unwrap_or_default();
        let mut c = label.chars();
        if let (Some(ch @ '0'..='9'), None) = (c.next(), c.next())
            && (b.starts_with("XCUIElementTypeButton") || b.starts_with("XCUIElementTypeKey "))
        {
            let n = |a| attribut(b, a).and_then(|v| v.parse::<f64>().ok());
            if let (Some(x), Some(y), Some(l), Some(h)) = (n("x"), n("y"), n("width"), n("height")) {
                d.touches.insert(ch, (x + l / 2.0, y + h / 2.0));
            }
        } else if ["Champ du code", "Passcode field"].contains(&label) {
            // « Valeurs saisies : 0 sur 6 », « 0 of 6 values entered »
            let mut nombres = attribut(b, "value").unwrap_or_default().split(|c: char| !c.is_ascii_digit()).filter_map(|m| m.parse().ok());
            d.champ = nombres.next().map(|n| (n, nombres.next()));
        }
    }
    d
}

async fn demande(wda: &Wda) -> Result<Demande> {
    let v = wda.appel("GET", "/source?format=xml", None, Duration::from_secs(20)).await?;
    Ok(lire(v["value"].as_str().unwrap_or_default()))
}

/// Seulement un iPhone du réseau local : le code ne part jamais sur internet.
pub fn adresse_locale(adresse: &str) -> Result<Ipv4Addr> {
    match adresse.trim().parse::<Ipv4Addr>() {
        Ok(a) if a.is_private() => Ok(a),
        _ => bail!("adresse Wi-Fi de l'iPhone attendue, par exemple 192.168.1.20"),
    }
}

/// Tape le code là où l'iPhone le demande, une seule fois. Rien n'est tapé sans demande à l'écran, ni dans un champ
/// déjà entamé, ni si la longueur ne va pas : ce serait un essai faux.
pub async fn taper_code(adresse: Ipv4Addr, code: &str) -> Result<&'static str> {
    taper_sur(Arc::new(Reseau(adresse)), code).await
}

/// iOS valide au dernier chiffre : si le code autorise un tunnel, il démarre là et coupe le réseau local, donc WDA.
const COUPE: &str = "Code tapé, puis liaison coupée : normal si un tunnel vient de démarrer. À vérifier sur l'iPhone";

async fn taper_sur(iphone: Arc<dyn IdeviceProvider>, code: &str) -> Result<&'static str> {
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_digit()) {
        bail!("la ferme n'a pas le code de cet iPhone");
    }
    let wda = Wda::nouveau(iphone);
    if !wda.pret(Duration::from_secs(4)).await {
        bail!("XCTest ne répond pas à cette adresse : rien n'a été tapé");
    }
    let d = demande(&wda).await?;
    let Some((saisis, attendus)) = d.champ else { bail!("aucune demande de code à l'écran : rien n'a été tapé") };
    if saisis > 0 {
        bail!("des chiffres sont déjà saisis sur l'iPhone : rien n'a été tapé");
    }
    if attendus.is_some_and(|n| n != code.len()) {
        bail!("l'iPhone attend un code d'une autre longueur : rien n'a été tapé");
    }
    let chemin = code.chars().map(|c| d.touches.get(&c).copied()).collect::<Option<Vec<_>>>().ok_or_else(|| anyhow!("touches du code introuvables : rien n'a été tapé"))?;
    wda.preparer().await?;
    for (n, point) in chemin.iter().enumerate() {
        // sans le détail : une erreur citerait la touche
        if wda.geste(&[*point], 60).await.is_err() {
            if n + 1 == chemin.len() && !wda.pret(Duration::from_secs(4)).await {
                return Ok(COUPE);
            }
            bail!("liaison perdue après {n} chiffres : efface-les sur l'iPhone avant de recommencer");
        }
    }
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(900)).await;
        match demande(&wda).await {
            Ok(d) if d.champ.is_none() => return Ok("Code accepté"),
            Ok(_) => {}
            Err(_) => return Ok(COUPE),
        }
    }
    bail!("la demande de code est toujours là : est-ce bien le code de cet iPhone ?")
}

#[cfg(test)]
mod essais {
    use super::*;
    use serde_json::Value;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn ecran(saisis: usize) -> String {
        let mut s = format!(
            "<XCUIElementTypeOther type=\"XCUIElementTypeOther\" value=\"Valeurs saisies : {saisis} sur 6\" label=\"Champ du code\" visible=\"true\" x=\"24\" y=\"248\" width=\"327\" height=\"18\"/>"
        );
        for n in 0..10 {
            for visible in [false, true] {
                s += &format!("<XCUIElementTypeButton label=\"{n}\" visible=\"{visible}\" x=\"{}\" y=\"300\" width=\"10\" height=\"20\"/>", n * 10 + usize::from(!visible) * 500);
            }
        }
        s
    }

    #[test]
    fn ecran_du_code() {
        let d = lire(&ecran(2));
        assert_eq!((d.champ, d.touches.len(), d.touches[&'3']), (Some((2, Some(6))), 10, (35.0, 310.0)));
        assert_eq!(lire("<XCUIElementTypeButton label=\"1\" visible=\"true\" x=\"1\" y=\"1\" width=\"1\" height=\"1\"/>").champ, None);
        assert!(adresse_locale("192.168.1.20").is_ok());
        for faux in ["8.8.8.8", "127.0.0.1", "exemple.fr", ""] {
            assert!(adresse_locale(faux).is_err(), "{faux}");
        }
    }

    /// Faux WDA : rend les touches reçues.
    async fn essai(saisis: usize, code: &str, coupe_apres: usize) -> (Result<&'static str>, Vec<i64>) {
        let (prise, port) = {
            let p = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let n = p.local_addr().unwrap().port();
            (p, n)
        };
        let recus = Arc::new(Mutex::new(Vec::new()));
        let r = recus.clone();
        let serveur = tokio::spawn(async move {
            loop {
                let (mut c, _) = prise.accept().await.unwrap();
                if r.lock().unwrap().len() >= coupe_apres {
                    continue;
                }
                let mut t = Vec::new();
                loop {
                    let mut b = [0; 4096];
                    let n = c.read(&mut b).await.unwrap();
                    t.extend_from_slice(&b[..n]);
                    let s = String::from_utf8_lossy(&t).to_string();
                    let Some((tete, corps)) = s.split_once("\r\n\r\n") else { continue };
                    let l: usize = tete.split("Content-Length: ").nth(1).unwrap().lines().next().unwrap().parse().unwrap();
                    if n > 0 && corps.len() < l {
                        continue;
                    }
                    let rep = if tete.contains("/source") {
                        serde_json::json!({"value": if r.lock().unwrap().len() == 6 { String::new() } else { ecran(saisis) }})
                    } else if tete.contains("/actions") {
                        let v: Value = serde_json::from_str(corps).unwrap();
                        r.lock().unwrap().push(v["actions"][0]["actions"][0]["x"].as_f64().unwrap() as i64 / 10);
                        if r.lock().unwrap().len() >= coupe_apres {
                            break; // reçu, mais la réponse n'arrive jamais
                        }
                        serde_json::json!({})
                    } else {
                        serde_json::json!({"sessionId": "s", "value": {"width": 375, "height": 667}})
                    }
                    .to_string();
                    c.write_all(format!("HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{rep}", rep.len()).as_bytes()).await.unwrap();
                    break;
                }
            }
        });
        let x = taper_sur(Arc::new(Local(port)), code).await;
        serveur.abort();
        let v = recus.lock().unwrap().clone();
        (x, v)
    }

    #[derive(Debug)]
    struct Local(u16);
    impl IdeviceProvider for Local {
        fn connect(&self, _: u16) -> Pin<Box<dyn Future<Output = Result<Idevice, IdeviceError>> + Send>> {
            let p = self.0;
            Box::pin(async move { Ok(Idevice::new(Box::new(tokio::net::TcpStream::connect(("127.0.0.1", p)).await?), "essai")) })
        }
        fn label(&self) -> &str {
            "essai"
        }
        fn get_pairing_file(&self) -> Pin<Box<dyn Future<Output = Result<PairingFile, IdeviceError>> + Send>> {
            Box::pin(async { Err(IdeviceError::NoEstablishedConnection) })
        }
    }

    #[tokio::test]
    async fn frappe() {
        let (r, t) = essai(0, "120394", 99).await;
        assert_eq!(r.unwrap(), "Code accepté");
        assert_eq!(t, [1, 2, 0, 3, 9, 4]);
        for (saisis, code) in [(2, "120394"), (0, "1234"), (0, ""), (0, "12a394")] {
            let (r, t) = essai(saisis, code, 99).await;
            assert!(r.is_err() && t.is_empty(), "{saisis} {code}");
        }
        // le tunnel démarre au dernier chiffre ; plus tôt, c'est une vraie perte
        assert_eq!(essai(0, "120394", 6).await.0.unwrap(), COUPE);
        assert!(essai(0, "120394", 3).await.0.unwrap_err().to_string().contains("après 2 chiffres"));
    }
}
