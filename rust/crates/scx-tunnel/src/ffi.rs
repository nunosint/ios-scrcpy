//! L'interface C pour l'extension Swift (wda/tunnel/scx_tunnel.h). Un seul tunnel par processus.

use crate::moteur::{Moteur, PORT_COMMANDES};
use std::ffi::{CStr, CString, c_char};
use std::sync::{Arc, Mutex, RwLock};

struct Tourne {
    moteur: Option<Moteur>,
    // lâché après le moteur
    _tokio: tokio::runtime::Runtime,
}

static TUNNEL: RwLock<Option<Tourne>> = RwLock::new(None);
static DEMARRAGE: Mutex<()> = Mutex::new(());

/// Démarre le tunnel. `sortie` reçoit chaque paquet pour l'iPhone, `garder` la configuration à mettre au trousseau
/// (1 si c'est fait) ; tous deux sont appelés depuis d'autres fils. Rend 1 si le tunnel tourne.
///
/// # Safety
/// `config` est une chaîne C terminée par zéro ; les deux fonctions restent valables jusqu'à scx_tunnel_arreter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scx_tunnel_demarrer(
    config: *const c_char,
    sortie: extern "C" fn(*const u8, usize),
    garder: extern "C" fn(*const c_char) -> i32,
) -> i32 {
    if config.is_null() {
        return 0;
    }
    let Ok(config) = serde_json::from_slice(unsafe { CStr::from_ptr(config) }.to_bytes()) else { return 0 };
    let _un = DEMARRAGE.lock().unwrap_or_else(|e| e.into_inner());
    scx_tunnel_arreter();
    // un seul fil : l'extension a très peu de mémoire
    let Ok(tokio) = tokio::runtime::Builder::new_multi_thread().worker_threads(1).max_blocking_threads(2).enable_all().build() else { return 0 };
    let moteur = {
        let _dans = tokio.enter();
        Moteur::demarrer(
            &config,
            PORT_COMMANDES,
            Arc::new(move |p: &[u8]| sortie(p.as_ptr(), p.len())),
            Arc::new(move |c: &str| CString::new(c).is_ok_and(|c| garder(c.as_ptr()) == 1)),
        )
    };
    *TUNNEL.write().unwrap_or_else(|e| e.into_inner()) = Some(Tourne { moteur: Some(moteur), _tokio: tokio });
    1
}

fn avec(f: impl FnOnce(&Moteur)) {
    if let Some(m) = TUNNEL.read().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|t| t.moteur.as_ref()) {
        f(m);
    }
}

/// Un paquet IP envoyé par l'iPhone.
///
/// # Safety
/// `paquet` désigne `long` octets lisibles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scx_tunnel_entrer(paquet: *const u8, long: usize) {
    if !paquet.is_null() && long > 0 {
        avec(|m| m.entrer(unsafe { std::slice::from_raw_parts(paquet, long) }));
    }
}

/// L'iPhone a changé de réseau (Wi-Fi, 4G) ; 0 : il n'en a plus.
#[unsafe(no_mangle)]
pub extern "C" fn scx_tunnel_reseau_change(present: i32) {
    avec(|m| m.reseau_change(present != 0));
}

#[unsafe(no_mangle)]
pub extern "C" fn scx_tunnel_arreter() {
    let ancien = TUNNEL.write().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(mut t) = ancien {
        t.moteur.take();
        t._tokio.shutdown_timeout(std::time::Duration::from_secs(1));
    }
}
