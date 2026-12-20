//! Quand iOS va-t-il demander le code pour XCTest ? Son journal le dit au moment même du lancement de WDA, sans
//! attendre un délai : « automationmode-writer » écrit « Previous authentication has not expired » quand l'accord
//! d'avant tient encore (aucune invite), sinon il demande une authentification et l'invite s'ouvre (SE EA201E,
//! iOS 27.2.1, 2026-12-17). Sans ces lignes (autre version d'iOS), la session garde son délai.

use idevice::IdeviceService;
use idevice::os_trace_relay::OsTraceRelayClient;
use idevice::provider::IdeviceProvider;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Invite {
    Rien,
    /// l'accord précédent tient encore, ou vient d'être donné : rien à taper
    PasBesoin,
    Demandee(Instant),
    Affichee(Instant),
}

/// L'état après une ligne du journal de l'iPhone.
pub fn suivre(avant: Invite, processus: &str, message: &str, maintenant: Instant) -> Invite {
    if processus == "automationmode-writer" {
        if message.contains("has not expired") || message.contains("set automation mode to ENABLED") {
            return Invite::PasBesoin;
        }
        if message.contains("valuatePolicy:") && !matches!(avant, Invite::Demandee(_) | Invite::Affichee(_)) {
            return Invite::Demandee(maintenant);
        }
    }
    // la fenêtre d'authentification d'iOS (CoreAuthUI) se charge
    if matches!(avant, Invite::Demandee(_)) && (processus.contains("CoreAuthUI") || (processus == "SpringBoard" && message.contains("CoreAuthUI"))) {
        return Invite::Affichee(maintenant);
    }
    avant
}

impl Invite {
    /// iOS a dit lui-même qu'il attend le code.
    pub fn attendu(self) -> bool {
        matches!(self, Invite::Demandee(_) | Invite::Affichee(_))
    }

    /// L'invite est à l'écran : 0,3 s pour qu'elle prenne le clavier ; jamais vue s'ouvrir (CoreAuthUI ne se montre
    /// pas sur un iPhone 12 mini), 0,8 s après la demande. Perdu, le code est retapé (session.rs).
    pub fn a_taper(self) -> bool {
        match self {
            Invite::Affichee(t) => t.elapsed() >= Duration::from_millis(300),
            Invite::Demandee(t) => t.elapsed() >= Duration::from_millis(800),
            _ => false,
        }
    }
}

/// Suit le journal de l'iPhone le temps d'un lancement ; arrêté quand on le lâche.
pub struct Guetteur(Arc<Mutex<Invite>>, Arc<AtomicBool>, tokio::task::AbortHandle);

impl Guetteur {
    pub fn lancer(provider: Arc<dyn IdeviceProvider>) -> Self {
        let etat = Arc::new(Mutex::new(Invite::Rien));
        let lu = Arc::new(AtomicBool::new(false));
        let tache = tokio::spawn(lire(provider, etat.clone(), lu.clone()));
        Self(etat, lu, tache.abort_handle())
    }

    /// Le journal de l'iPhone se lit : la demande du code s'y verra, inutile de taper à l'aveugle.
    pub fn lit(&self) -> bool {
        self.1.load(Ordering::Relaxed)
    }

    pub fn etat(&self) -> Invite {
        *self.0.lock().unwrap()
    }
}

impl Drop for Guetteur {
    fn drop(&mut self) {
        self.2.abort();
    }
}

async fn lire(provider: Arc<dyn IdeviceProvider>, etat: Arc<Mutex<Invite>>, lu: Arc<AtomicBool>) {
    let Ok(client) = OsTraceRelayClient::connect(&*provider).await else { return };
    let Ok(mut flux) = client.start_trace(None).await else { return };
    while let Ok(l) = flux.next().await {
        lu.store(true, Ordering::Relaxed);
        let processus = l.filename.rsplit('/').next().unwrap_or_default();
        let mut e = etat.lock().unwrap();
        let apres = suivre(*e, processus, &l.message, Instant::now());
        if apres != *e {
            crate::session::journal(match apres {
                Invite::PasBesoin => "XCTest : iOS a donné son accord",
                Invite::Demandee(_) => "XCTest : iOS demande une authentification",
                Invite::Affichee(_) => "XCTest : invite du code à l'écran",
                Invite::Rien => "",
            });
        }
        *e = apres;
    }
    lu.store(false, Ordering::Relaxed);
}

/// Ce que dit une ligne du journal sur le pavé du code de l'écran verrouillé : affiché, retiré, ou rien.
fn pave(processus: &str, message: &str) -> Option<bool> {
    let m = message.strip_prefix("Setting passcode lock visible ").filter(|_| processus == "SpringBoard")?;
    Some(m.starts_with('1'))
}

/// Guette le pavé du code de l'écran verrouillé, le temps d'un déverrouillage ; arrêté quand on le lâche.
pub struct Pave(tokio::sync::watch::Receiver<Option<bool>>, tokio::task::AbortHandle);

impl Pave {
    pub fn lancer(provider: Arc<dyn IdeviceProvider>) -> Self {
        let (dire, lu) = tokio::sync::watch::channel(None);
        let tache = tokio::spawn(async move {
            let Ok(client) = OsTraceRelayClient::connect(&*provider).await else { return };
            let Ok(mut flux) = client.start_trace(None).await else { return };
            while let Ok(l) = flux.next().await {
                let vu = pave(l.filename.rsplit('/').next().unwrap_or_default(), &l.message);
                dire.send_if_modified(|e| {
                    let apres = vu.or(*e).or(Some(false));
                    std::mem::replace(e, apres) != apres
                });
            }
        });
        Self(lu, tache.abort_handle())
    }

    /// Le journal se lit (première ligne reçue).
    pub async fn pret(&mut self, max: Duration) -> bool {
        matches!(tokio::time::timeout(max, self.0.wait_for(Option::is_some)).await, Ok(Ok(_)))
    }

    pub async fn affiche(&mut self, max: Duration) -> bool {
        matches!(tokio::time::timeout(max, self.0.wait_for(|e| *e == Some(true))).await, Ok(Ok(_)))
    }
}

impl Drop for Pave {
    fn drop(&mut self) {
        self.1.abort();
    }
}

#[cfg(test)]
mod essais {
    use super::*;

    const ECRIVAIN: &str = "automationmode-writer";

    #[test]
    fn accord_encore_valable() {
        // lignes relevées sur le SE le 2026-12-17
        let t = Instant::now();
        let e = suivre(Invite::Rien, ECRIVAIN, "Received connection request", t);
        assert_eq!(e, Invite::Rien);
        let e = suivre(e, ECRIVAIN, "canEvaluatePolicy:2 on LAContext[47:367:474] cid:96 returned YES", t);
        assert_eq!(e, Invite::Demandee(t));
        assert!(!e.a_taper(), "pas tout de suite : la ligne suivante dit s'il faut un code");
        assert_eq!(suivre(e, ECRIVAIN, "Previous authentication has not expired", t), Invite::PasBesoin);
        assert!(!Invite::PasBesoin.a_taper());
    }

    #[test]
    fn pave_de_l_ecran_verrouille() {
        // lignes relevées sur le SE A0401E le 2026-12-20
        assert_eq!(pave("SpringBoard", "Setting passcode lock visible 1"), Some(true));
        assert_eq!(pave("SpringBoard", "Setting passcode lock visible 0"), Some(false));
        assert_eq!(pave("SpringBoard", "[UIUnlock] Returning YES."), None, "accepté, mais rien à l'écran");
        assert_eq!(pave("backboardd", "Setting passcode lock visible 1"), None);
    }

    #[test]
    fn invite_affichee() {
        let Some(avant) = Instant::now().checked_sub(Duration::from_secs(2)) else { return };
        let e = suivre(Invite::Rien, ECRIVAIN, "canEvaluatePolicy:2 on LAContext[1:2:3] cid:4 returned YES", avant);
        assert!(e.a_taper(), "demandée depuis 2 s, rien d'autre : l'invite attend");
        let e = suivre(e, "CoreAuthUI", "activated", Instant::now());
        assert!(matches!(e, Invite::Affichee(_)) && !e.a_taper(), "0,3 s pour prendre le clavier");
        assert_eq!(suivre(Invite::Rien, "SpringBoard", "CoreAuthUI", avant), Invite::Rien, "une autre app s'authentifie");
        assert_eq!(suivre(e, ECRIVAIN, "Successfully set automation mode to ENABLED", avant), Invite::PasBesoin);
    }
}
