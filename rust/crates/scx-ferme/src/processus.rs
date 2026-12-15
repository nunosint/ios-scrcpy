//! Processus lancés par la ferme (sessions, tunnel) et charge de la machine, selon le système.
//! Unix : un groupe par processus, SIGTERM puis SIGKILL. Windows : l'arrêt poli est la fermeture de l'entrée
//! standard (scx_device::systeme), puis le processus est tué.

use std::time::Duration;
use tokio::process::{Child, Command};

/// Prépare la commande : entrée standard, et groupe à part (Unix).
#[cfg(unix)]
pub fn a_part(commande: &mut Command) {
    commande.stdin(std::process::Stdio::null()).env_remove(scx_device::systeme::ARRET_PAR_ENTREE).process_group(0);
}
#[cfg(not(unix))]
pub fn a_part(commande: &mut Command) {
    commande.stdin(std::process::Stdio::piped()).env(scx_device::systeme::ARRET_PAR_ENTREE, "1");
}

/// Demande l'arrêt, attend `delai`, puis tue. `groupe` : la demande va à tout ce que le processus a lancé (Unix).
pub async fn arreter(enfant: &mut Child, groupe: bool, delai: Duration) {
    #[cfg(unix)]
    let Some(pid) = enfant.id().map(|p| p as i32) else { return };
    #[cfg(unix)]
    // SAFETY : notre propre enfant, pas encore attendu : son numéro est toujours le sien.
    unsafe {
        if groupe { libc::killpg(pid, libc::SIGTERM) } else { libc::kill(pid, libc::SIGTERM) };
    }
    #[cfg(not(unix))]
    {
        let _ = groupe;
        drop(enfant.stdin.take());
    }
    if tokio::time::timeout(delai, enfant.wait()).await.is_ok() {
        return;
    }
    #[cfg(unix)]
    // SAFETY : comme plus haut.
    unsafe {
        libc::killpg(pid, libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = enfant.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(5), enfant.wait()).await;
}

/// Charge moyenne sur 1 min (Windows ne la tient pas : processeur occupé depuis la lecture précédente × cœurs).
#[cfg(unix)]
pub fn charge_moyenne(_coeurs: usize) -> Option<f64> {
    let mut moyennes = [0f64; 3];
    // SAFETY : getloadavg écrit au plus trois valeurs.
    (unsafe { libc::getloadavg(moyennes.as_mut_ptr(), 3) } >= 1).then_some(moyennes[0])
}
#[cfg(not(windows))]
pub fn memoire_windows() -> Option<(u64, u64)> {
    None
}

#[cfg(windows)]
mod win {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetSystemTimes(repos: *mut u64, noyau: *mut u64, utilisateur: *mut u64) -> i32;
        pub fn GlobalMemoryStatusEx(etat: *mut Memoire) -> i32;
    }
    #[repr(C)]
    #[derive(Default)]
    pub struct Memoire {
        pub taille: u32,
        pub pourcent: u32,
        pub totale: u64,
        pub libre: u64,
        pub autres: [u64; 5],
    }
}
#[cfg(windows)]
pub fn charge_moyenne(coeurs: usize) -> Option<f64> {
    static AVANT: std::sync::Mutex<(u64, u64, f64)> = std::sync::Mutex::new((0, 0, 0.0));
    let (mut repos, mut noyau, mut utilisateur) = (0u64, 0u64, 0u64);
    // SAFETY : trois FILETIME (64 bits) à nous. Le temps du noyau contient celui du repos.
    if unsafe { win::GetSystemTimes(&mut repos, &mut noyau, &mut utilisateur) } == 0 {
        return None;
    }
    let total = noyau + utilisateur;
    let mut avant = AVANT.lock().unwrap();
    let ecoule = total.saturating_sub(avant.0);
    // deux lectures trop proches (< 1 s de temps processeur par cœur, en centaines de ns) : la valeur d'avant
    if ecoule >= coeurs as u64 * 10_000_000 {
        let occupe = 1.0 - repos.saturating_sub(avant.1) as f64 / ecoule as f64;
        *avant = (total, repos, occupe.clamp(0.0, 1.0));
    }
    Some(avant.2 * coeurs as f64)
}
/// (totale, disponible) en Kio
#[cfg(windows)]
pub fn memoire_windows() -> Option<(u64, u64)> {
    let mut m = win::Memoire { taille: std::mem::size_of::<win::Memoire>() as u32, ..Default::default() };
    // SAFETY : structure à nous, taille renseignée.
    (unsafe { win::GlobalMemoryStatusEx(&mut m) } != 0).then(|| (m.totale / 1024, m.libre / 1024))
}
