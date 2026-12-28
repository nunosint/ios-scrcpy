//! iPhones sans câble : la clé se crée seule quand l'iPhone est branché, puis la ferme le retrouve sur le Wi-Fi.
//! Sa session ne démarre que si quelqu'un la demande (l'iPhone peut être dans une poche) et s'arrête quand plus
//! personne ne le regarde.

use crate::{Chef, Telephone, cle_de};
use scx_device::sans_fil;
use std::collections::HashMap;
use std::sync::{Arc, atomic::Ordering::Relaxed};
use std::time::{Duration, Instant};

const PAS: Duration = Duration::from_secs(3);
/// Chercher sur tout le réseau un iPhone qui n'est plus à son adresse
const TOUR_COMPLET: Duration = Duration::from_secs(45);
/// Muet ce nombre de fois de suite : plus sur le Wi-Fi
const MUET: u32 = 3;
/// Session sans câble que personne ne regarde : arrêtée (batterie)
const REPOS: Duration = Duration::from_secs(600);
const ESSAIS_CLE: u32 = 5;

impl Telephone {
    /// Joignable par le Wi-Fi, et pas par le câble
    pub(crate) fn en_wifi_seul(&self) -> bool {
        self.wifi.lock().unwrap().is_some()
    }

    /// Demandé par quelqu'un alors qu'il n'a pas de câble
    pub(crate) fn passer_par_le_wifi(&self) {
        self.par_wifi.store(self.en_wifi_seul(), Relaxed);
    }

    /// Sur l'USB : le câble d'abord.
    pub(crate) fn sur_cable(&self) {
        self.par_wifi.store(false, Relaxed);
        *self.wifi.lock().unwrap() = None;
    }
}

pub(crate) async fn boucle(chef: Arc<Chef>) {
    let mut tour: Option<Instant> = None;
    let mut muets: HashMap<String, u32> = HashMap::new();
    let mut vus: HashMap<String, Instant> = HashMap::new();
    let mut cles: HashMap<String, (u32, Instant)> = HashMap::new();
    while !chef.arrete() {
        let tels: Vec<_> = chef.telephones.lock().unwrap().clone();
        let (cable, sans): (Vec<_>, Vec<_>) = tels.into_iter().partition(|t| chef.sur_usb(&t.cle));
        creer_cles(&chef, &cable, &mut cles).await;

        let avec_cle: Vec<_> = sans.iter().filter(|t| sans_fil::a_une_cle(&t.udid)).collect();
        let udids: Vec<String> = avec_cle.iter().map(|t| t.udid.clone()).collect();
        // tout juste débranché : quelqu'un l'attend, on cherche partout sans attendre le prochain tour
        let attendu = avec_cle.iter().any(|t| !t.en_wifi_seul() && t.etat.lock().unwrap().absent_depuis.is_some_and(|d| d.elapsed() < TOUR_COMPLET));
        let complet = attendu || tour.is_none_or(|t| t.elapsed() >= TOUR_COMPLET);
        if complet {
            tour = Some(Instant::now());
        }
        let trouves = if udids.is_empty() { HashMap::new() } else { sans_fil::chercher(&udids, complet).await };
        for t in &sans {
            if chef.sur_usb(&t.cle) {
                continue; // branché pendant la recherche
            }
            if let Some(ip) = trouves.get(&t.udid) {
                muets.remove(&t.cle);
                *t.wifi.lock().unwrap() = Some(*ip);
            } else if t.en_wifi_seul() {
                let n = muets.entry(t.cle.clone()).or_default();
                *n += 1;
                if *n >= MUET {
                    *t.wifi.lock().unwrap() = None;
                    t.par_wifi.store(false, Relaxed);
                }
            }
            // regardé, ou pas encore prêt : le repos ne court pas
            let occupe = {
                let e = t.etat.lock().unwrap();
                e.regardee || e.etat != "prêt"
            };
            let depuis = vus.entry(t.cle.clone()).or_insert_with(Instant::now);
            if occupe || !t.par_wifi.load(Relaxed) {
                *depuis = Instant::now();
            } else if depuis.elapsed() >= REPOS {
                t.par_wifi.store(false, Relaxed);
                chef.noter(&t.nom(), "sans câble et plus regardé", "session arrêtée pour sa batterie");
            }
        }
        tokio::time::sleep(PAS).await;
    }
}

/// Une clé pour chaque iPhone branché et prêt qui n'en a pas.
async fn creer_cles(chef: &Chef, cable: &[Arc<Telephone>], essais: &mut HashMap<String, (u32, Instant)>) {
    let a_faire: Vec<_> = cable
        .iter()
        .filter(|t| t.etat.lock().unwrap().etat == "prêt" && !sans_fil::a_une_cle(&t.udid))
        .filter(|t| essais.get(&t.cle).is_none_or(|(n, quand)| *n < ESSAIS_CLE && quand.elapsed() >= Duration::from_secs(60)))
        .collect();
    if a_faire.is_empty() {
        return;
    }
    let Ok(Ok(iphones)) = tokio::time::timeout(Duration::from_secs(5), scx_device::lister()).await else { return };
    for t in a_faire {
        let Some(i) = iphones.iter().find(|i| cle_de(&i.udid) == t.cle) else { continue };
        let n = essais.entry(t.cle.clone()).or_insert((0, Instant::now()));
        *n = (n.0 + 1, Instant::now());
        match sans_fil::jumeler(i).await {
            Ok(()) => chef.noter(&t.nom(), "accès par le Wi-Fi prêt", "il restera pilotable sans câble"),
            Err(e) if n.0 >= ESSAIS_CLE => chef.noter(&t.nom(), &format!("accès par le Wi-Fi pas créé : {e:#}"), "réessayé au prochain démarrage de la ferme"),
            Err(_) => {} // verrouillé, sans doute : au prochain passage
        }
    }
}
