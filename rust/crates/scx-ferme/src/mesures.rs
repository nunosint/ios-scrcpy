//! Relevé par USB de chaque iPhone branché, toutes les minutes : modèle, iOS, batterie, charge, température,
//! santé de la batterie, cycles. Lu par lockdown et le registre de batterie : ni WDA ni la session ne sont touchés.

use crate::Chef;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Instant;
use std::sync::Arc;
use std::time::Duration;

const PAS: Duration = Duration::from_secs(60);

pub async fn boucle(chef: Arc<Chef>) {
    tokio::time::sleep(Duration::from_secs(3)).await;
    while !chef.arrete() {
        if let Ok(Ok(mut branches)) = tokio::time::timeout(Duration::from_secs(5), scx_device::lister()).await {
            let tels: Vec<_> = chef.telephones.lock().unwrap().clone();
            for t in tels.iter().filter(|t| t.par_wifi.load(std::sync::atomic::Ordering::Relaxed)) {
                branches.extend(scx_device::sans_fil::trouver(&t.udid).await);
            }
            for iphone in branches {
                let Some(t) = tels.iter().find(|t| t.cle == crate::cle_de(&iphone.udid)) else { continue };
                let infos = tokio::time::timeout(Duration::from_secs(8), iphone.infos()).await.ok().and_then(|r| r.ok());
                let batterie = tokio::time::timeout(Duration::from_secs(8), iphone.batterie()).await.ok().and_then(|r| r.ok());
                // Nom donné sur l'iPhone (Réglages > Général > Informations) : la ferme le reprend tant que
                // l'iPhone porte encore le nom donné à son arrivée (« iPhone 30001E »), jamais s'il a été renommé
                // dans l'app.
                let nom_iphone = infos.as_ref().map(|i| i.nom.trim().to_owned()).unwrap_or_default();
                let defaut = format!("iPhone {}", &t.cle[t.cle.len().saturating_sub(6)..]);
                if !nom_iphone.is_empty() && nom_iphone != "iPhone" && t.nom() == defaut && nom_iphone != defaut {
                    if let Err(e) = chef.renommer(t, &nom_iphone).await {
                        chef.noter(&t.nom(), &format!("nom de l'iPhone « {nom_iphone} » non repris : {e:#}"), "");
                    }
                }
                let mut m = t.mesures.lock().unwrap();
                if let Some(i) = infos {
                    m["modele"] = json!(i.modele);
                    m["ios"] = json!(i.ios);
                    m["nom_iphone"] = json!(i.nom);
                }
                let relancer = batterie.as_ref().and_then(|b| {
                    let pct = b.pourcent? as f64;
                    let d = decharge(&t.cle, pct, b.en_charge == Some(true));
                    m["decharge"] = d.as_ref().map(|d| json!({"perte": d.perte, "minutes": d.minutes, "par_heure": d.par_heure})).unwrap_or(Value::Null);
                    let (active, seuil) = *chef.relance_decharge.lock().unwrap();
                    d.filter(|_| active && iphone.id_usb != scx_device::sans_fil::SANS_CABLE && pct <= seuil && relance_permise(&t.cle)).map(|d| (d, pct))
                });
                if let Some(b) = batterie {
                    m["batterie"] = json!(b.pourcent);
                    m["sante"] = json!(b.sante);
                    m["temperature"] = json!(b.temperature.map(|t| (t * 10.0).round() / 10.0));
                    m["cycles"] = json!(b.cycles);
                    m["en_charge"] = json!(b.en_charge);
                }
                m["heure"] = json!(crate::maintenant_texte());
                drop(m);
                // Il se vide alors qu'il est branché, et passe sous le seuil : la prise USB est relancée (comme un
                // débranchement-rebranchement), ce qui relance la charge. À 0 % il faudrait retaper le code à la main.
                if let Some((d, pct)) = relancer {
                    let (chef, t) = (chef.clone(), t.clone());
                    tokio::spawn(async move {
                        let r = tokio::time::timeout(Duration::from_secs(40), crate::usb::relancer_prise(&t.udid)).await;
                        let suite = match r {
                            Ok(Ok(m)) => m,
                            Ok(Err(e)) => format!("échec : {e:#}"),
                            Err(_) => "échec : pas de réponse en 40 s".into(),
                        };
                        chef.noter(&t.nom(), &format!("se décharge branché ({pct} %, −{:.0} % en {} min) : prise USB relancée", d.perte, d.minutes), &suite);
                    });
                }
            }
        }
        tokio::time::sleep(PAS).await;
    }
}

/// Batterie relevée chaque minute, par iPhone (la dernière heure)
static RELEVES: Mutex<Option<HashMap<String, VecDeque<(Instant, f64)>>>> = Mutex::new(None);
/// Dernière relance USB automatique, par iPhone
static RELANCES: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

pub(crate) struct Decharge {
    pub perte: f64,
    pub minutes: u64,
    pub par_heure: f64,
}

/// Un iPhone branché perd plus qu'il ne gagne : au moins 3 points perdus sur les 15 dernières minutes au moins,
/// sans être en charge. (Un iPhone plein qui oscille entre 100 et 99 % n'est pas compté.)
pub(crate) fn decharge(cle: &str, pct: f64, en_charge: bool) -> Option<Decharge> {
    let mut g = RELEVES.lock().unwrap();
    let r = g.get_or_insert_with(HashMap::new).entry(cle.to_owned()).or_default();
    let maintenant = Instant::now();
    r.push_back((maintenant, pct));
    while r.front().is_some_and(|(t, _)| maintenant.duration_since(*t) > Duration::from_secs(3600)) {
        r.pop_front();
    }
    evaluer(r, en_charge)
}

fn evaluer(r: &VecDeque<(Instant, f64)>, en_charge: bool) -> Option<Decharge> {
    let (&(t0, _), &(t1, dernier)) = (r.front()?, r.back()?);
    let duree = t1.duration_since(t0);
    if en_charge || duree < Duration::from_secs(15 * 60) {
        return None;
    }
    let haut = r.iter().map(|(_, p)| *p).fold(f64::MIN, f64::max);
    let perte = haut - dernier;
    // en baisse jusqu'au bout : le dernier relevé est le plus bas
    let bas = r.iter().map(|(_, p)| *p).fold(f64::MAX, f64::min);
    (perte >= 3.0 && dernier <= bas).then(|| Decharge {
        perte,
        minutes: duree.as_secs() / 60,
        par_heure: (perte * 3600.0 / duree.as_secs_f64() * 10.0).round() / 10.0,
    })
}

/// Au plus une relance automatique par iPhone toutes les 30 minutes (le temps que la charge reprenne)
fn relance_permise(cle: &str) -> bool {
    let mut g = RELANCES.lock().unwrap();
    let r = g.get_or_insert_with(HashMap::new);
    if r.get(cle).is_some_and(|t| t.elapsed() < Duration::from_secs(30 * 60)) {
        return false;
    }
    r.insert(cle.to_owned(), Instant::now());
    true
}

#[cfg(test)]
mod essais_decharge {
    use super::*;

    fn serie(pcts: &[f64], pas_min: u64) -> VecDeque<(Instant, f64)> {
        let debut = Instant::now() - Duration::from_secs(pas_min * 60 * pcts.len() as u64);
        pcts.iter().enumerate().map(|(i, p)| (debut + Duration::from_secs(i as u64 * pas_min * 60), *p)).collect()
    }

    #[test]
    fn se_vide() {
        let d = evaluer(&serie(&[60.0, 59.0, 58.0, 57.0, 56.0, 55.0], 4), false).unwrap();
        assert_eq!(d.perte, 5.0);
        assert_eq!(d.minutes, 20);
    }

    #[test]
    fn pas_assez_long_ou_en_charge() {
        assert!(evaluer(&serie(&[60.0, 55.0], 5), false).is_none());
        assert!(evaluer(&serie(&[60.0, 59.0, 58.0, 57.0, 56.0, 55.0], 4), true).is_none());
    }

    #[test]
    fn plein_qui_oscille_ou_reprend() {
        assert!(evaluer(&serie(&[100.0, 99.0, 100.0, 99.0, 100.0, 99.0], 4), false).is_none());
        // a baissé puis remonte : la charge a repris
        assert!(evaluer(&serie(&[60.0, 56.0, 55.0, 56.0, 57.0, 58.0], 4), false).is_none());
    }
}
