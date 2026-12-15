//! `scx ferme-service` : tient la ferme en marche là où il n'y a pas systemd (serveur Windows, par une tâche
//! planifiée au démarrage). Elle est relancée si elle s'arrête ; son journal et son jeton sont dans le dossier de
//! ferme.json. Pour l'arrêter poliment, créer « arret-demande » dans ce dossier : il est effacé une fois fini.

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

pub const DEMANDE: &str = "arret-demande";
/// Les sessions ferment WDA et verrouillent leur iPhone avant de partir.
const ARRET_MAX: Duration = Duration::from_secs(45);

pub fn tenir(programme: &Path, config: &Path, arguments: &[String]) -> Result<()> {
    let dossier = config.parent().context("dossier de ferme.json")?;
    let jeton = std::fs::read_to_string(dossier.join("jeton-chef")).context("jeton-chef")?;
    let demande = dossier.join(DEMANDE);
    let _ = std::fs::remove_file(&demande);
    let chemin_journal = dossier.join("ferme.log");
    loop {
        if std::fs::metadata(&chemin_journal).is_ok_and(|m| m.len() > 4_000_000) {
            let _ = std::fs::rename(&chemin_journal, dossier.join("ferme.log.1"));
        }
        let journal = std::fs::OpenOptions::new().create(true).append(true).open(&chemin_journal)?;
        let mut ferme = std::process::Command::new(programme)
            .arg("ferme")
            .arg(config)
            .args(arguments)
            .env("SCX_JETON", jeton.trim())
            .env(scx_device::systeme::ARRET_PAR_ENTREE, "1")
            .stdin(Stdio::piped())
            .stdout(journal.try_clone()?)
            .stderr(journal)
            .spawn()
            .context("ferme pas lancée")?;
        let debut = Instant::now();
        while ferme.try_wait()?.is_none() {
            if demande.exists() {
                drop(ferme.stdin.take());
                let fin = Instant::now() + ARRET_MAX;
                while ferme.try_wait()?.is_none() && Instant::now() < fin {
                    std::thread::sleep(Duration::from_millis(100));
                }
                let _ = ferme.kill();
                let _ = ferme.wait();
                std::fs::remove_file(&demande)?;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        // arrêtée d'elle-même : relancée, moins vite si elle ne tient pas debout
        let pause = if debut.elapsed() < Duration::from_secs(20) { 10 } else { 2 };
        for _ in 0..pause * 4 {
            if demande.exists() {
                std::fs::remove_file(&demande)?;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

#[cfg(all(test, unix))]
mod essais {
    use super::*;

    /// Une fausse ferme qui ne s'arrête qu'à la fermeture de son entrée, et le dit.
    #[test]
    fn arret_demande_poli() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("scx-service-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("jeton-chef"), "J\n").unwrap();
        let faux = d.join("scx");
        std::fs::write(&faux, "#!/bin/sh\necho \"debut $SCX_JETON $1 $3\"\ncat >/dev/null\necho poli\n").unwrap();
        std::fs::set_permissions(&faux, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (p, c) = (faux.clone(), d.join("ferme.json"));
        let fil = std::thread::spawn(move || tenir(&p, &c, &["--port".into()]));
        let journal = || std::fs::read_to_string(d.join("ferme.log")).unwrap_or_default();
        for _ in 0..100 {
            if journal().contains("debut") { break; }
            std::thread::sleep(Duration::from_millis(50));
        }
        std::fs::write(d.join(DEMANDE), "").unwrap();
        fil.join().unwrap().unwrap();
        assert_eq!(journal(), "debut J ferme --port\npoli\n");
        assert!(!d.join(DEMANDE).exists());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
