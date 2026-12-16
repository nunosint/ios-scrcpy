//! L'iPhone utilisé à la main : iOS écrit au journal système chaque contact avec l'identifiant de l'écran tactile
//! qui l'a produit. Le doigt virtuel (CoreDevice) et l'écran physique n'ont pas le même : un contact sur l'écran
//! physique, c'est quelqu'un qui tient l'iPhone, et la ferme ne doit pas le verrouiller sous ses doigts.
//!
//! Le journal système est bavard (plusieurs centaines de lignes par seconde écran allumé) : écouté seulement entre le
//! dernier usage et le verrouillage, quand personne ne regarde l'écran dans l'app.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use idevice::{IdeviceService, provider::IdeviceProvider, syslog_relay::SyslogRelayClient};

use crate::session::journal;

/// Sans usage ni toucher depuis ce temps, on n'écoute plus (verrouillage abandonné, écran éteint à la main).
const ECOUTE_MAX: Duration = Duration::from_secs(600);

/// Les identifiants des écrans physiques sont courts (1000009D1, numéro de registre IOKit) ; ceux des écrans
/// virtuels sont tirés d'une horloge et dépassent 2^40 (7CA2DDDE0006F0). Relevé sur iOS 27.2.
const PHYSIQUE_MAX: u64 = 1 << 40;

#[derive(Default)]
pub struct Toucher {
    /// dernier usage depuis l'app (None : verrouillé depuis)
    usage: Mutex<Option<Instant>>,
    /// dernier contact sur l'écran physique
    contact: Mutex<Option<Instant>>,
    regarde: AtomicBool,
}

impl Toucher {
    pub fn utilise(&self) {
        *self.usage.lock().unwrap() = Some(Instant::now());
    }

    pub fn verrouille(&self) {
        *self.usage.lock().unwrap() = None;
    }

    /// Verrouillé par nous, et pas servi depuis.
    pub fn endormi(&self) -> bool {
        self.usage.lock().unwrap().is_none()
    }

    /// Quelqu'un regarde l'écran dans l'app : pas de verrouillage en vue, rien à écouter.
    pub fn regarde(&self, oui: bool) {
        self.regarde.store(oui, Ordering::Relaxed);
        if oui {
            self.utilise();
        }
    }

    /// Secondes depuis le dernier contact à la main.
    pub fn il_y_a(&self) -> Option<u64> {
        self.contact.lock().unwrap().map(|t| t.elapsed().as_secs())
    }

    /// Quelqu'un s'en sert à la main en ce moment (contact depuis moins d'une minute).
    pub fn en_main(&self) -> bool {
        self.il_y_a().is_some_and(|s| s < 60)
    }

    /// Un contact à la main depuis cet instant ?
    pub fn touche_depuis(&self, debut: Instant) -> bool {
        self.contact.lock().unwrap().is_some_and(|t| t >= debut)
    }

    fn a_ecouter(&self) -> bool {
        let recent = |t: Option<Instant>| t.is_some_and(|t| t.elapsed() < ECOUTE_MAX);
        let usage = *self.usage.lock().unwrap();
        usage.is_some() && !self.regarde.load(Ordering::Relaxed) && (recent(usage) || recent(*self.contact.lock().unwrap()))
    }

    /// Un contact physique ; vrai si c'est le début d'une utilisation à la main (rien depuis une minute).
    fn touche(&self) -> bool {
        let avant = self.contact.lock().unwrap().replace(Instant::now());
        avant.is_none_or(|t| t.elapsed() > Duration::from_secs(60))
    }
}

/// « backboardd(BackBoardHIDTouchEventProcessor)[75] <Notice>: [1000009D1] contact 2 presence: touching »
pub fn contact_physique(ligne: &str) -> bool {
    let Some((_, reste)) = ligne.split_once("backboardd(BackBoardHIDTouchEventProcessor)") else { return false };
    let Some((_, reste)) = reste.split_once(">: [") else { return false };
    let Some((id, reste)) = reste.split_once(']') else { return false };
    reste.starts_with(" contact ") && reste.contains("presence: touching") && u64::from_str_radix(id, 16).is_ok_and(|i| i < PHYSIQUE_MAX)
}

pub async fn suivre(provider: Arc<dyn IdeviceProvider>, t: Arc<Toucher>) {
    let mut pas = tokio::time::interval(Duration::from_secs(1));
    pas.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        pas.tick().await;
        if !t.a_ecouter() {
            continue;
        }
        let Ok(Ok(mut relais)) = tokio::time::timeout(Duration::from_secs(10), SyslogRelayClient::connect(&*provider)).await else {
            tokio::time::sleep(Duration::from_secs(15)).await;
            continue;
        };
        loop {
            tokio::select! {
                l = relais.next() => match l {
                    Ok(l) => {
                        if contact_physique(&l) && t.touche() {
                            journal("iPhone utilisé à la main : pas de verrouillage tant qu'il sert");
                        }
                    }
                    Err(_) => break,
                },
                _ = pas.tick() => if !t.a_ecouter() { break },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_de_la_main_pas_du_doigt_virtuel() {
        let l = |id: &str, quoi: &str| format!("Dec 15 12:32:27 iPhone backboardd(BackBoardHIDTouchEventProcessor)[75] <Notice>: [{id}] contact 2 presence: {quoi}\n");
        assert!(contact_physique(&l("1000009D1", "touching")));
        assert!(!contact_physique(&l("7CA2DDDE0006F0", "touching")), "doigt virtuel");
        assert!(!contact_physique(&l("1000009D1", "none")), "doigt levé");
        assert!(!contact_physique("Dec 15 12:32:26 iPhone backboardd[75] <Notice>:   send mode (wakeOnTouch/0xFE) to digitizer service 1000009D1"));
        assert!(!contact_physique(""));
    }

    #[test]
    fn ecoute_seulement_entre_l_usage_et_le_verrouillage() {
        let t = Toucher::default();
        assert!(!t.a_ecouter() && t.il_y_a().is_none() && !t.en_main());
        let avant = Instant::now();
        t.regarde(true);
        assert!(!t.a_ecouter(), "regardé dans l'app : rien à écouter");
        t.regarde(false);
        assert!(t.a_ecouter());
        assert!(t.touche() && !t.touche(), "noté une fois par utilisation");
        assert_eq!(t.il_y_a(), Some(0));
        assert!(t.en_main() && t.touche_depuis(avant) && !t.touche_depuis(Instant::now() + Duration::from_secs(1)));
        t.verrouille();
        assert!(!t.a_ecouter());
    }
}
