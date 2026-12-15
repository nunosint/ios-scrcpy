//! L'ordinateur où tourne l'app : ce qui se fait autrement sur Mac et sous Windows (presse-papiers, dossiers,
//! ferme locale, mise à jour). Le reste du code ne connaît que ces fonctions.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Une commande sans fenêtre : sous Windows, chaque ssh lancé par l'app ouvrirait sinon une console noire.
pub fn cmd_sync(programme: impl AsRef<OsStr>) -> std::process::Command {
    #[allow(unused_mut)]
    let mut c = std::process::Command::new(programme);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, SANS_FENETRE);
    c
}
pub fn cmd(programme: impl AsRef<OsStr>) -> tokio::process::Command {
    cmd_sync(programme).into()
}
#[cfg(windows)]
const SANS_FENETRE: u32 = 0x0800_0000;

/// Tout début de `main`. Vrai si ce lancement est terminé (l'app appelée par ssh pour donner un mot de passe).
pub fn preparer() -> bool {
    #[cfg(windows)]
    {
        // ssh demande le mot de passe à SSH_ASKPASS : c'est cette app, relancée (voir autoriser_cle)
        if std::env::var_os("SCX_ASKPASS").is_some() {
            use std::io::Write;
            let _ = writeln!(std::io::stdout(), "{}", std::env::var("SCX_MDP").unwrap_or_default());
            return true;
        }
        if std::env::var_os("HOME").is_none_or(|h| h.is_empty())
            && let Some(profil) = std::env::var_os("USERPROFILE")
        {
            // SAFETY : début de main, aucun autre fil ne lit l'environnement.
            unsafe { std::env::set_var("HOME", profil) };
        }
    }
    false
}

/// Fichiers livrés avec l'app (WDA, image développeur) : Contents/Resources, ou Resources à côté de l'exe.
pub fn ressources() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let d = exe.parent()?;
    Some(if cfg!(target_os = "macos") { d.parent()?.join("Resources") } else { d.join("Resources") })
}

pub fn lire_presse() -> Result<String, String> {
    let sortie = if cfg!(windows) {
        powershell("[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false);[Console]::Out.Write((Get-Clipboard -Raw))").output()
    } else {
        cmd_sync("pbpaste").output()
    };
    Ok(String::from_utf8_lossy(&sortie.map_err(|e| e.to_string())?.stdout).into_owned())
}

pub fn ecrire_presse(texte: &str) -> Result<(), String> {
    use std::io::Write;
    let mut c = if cfg!(windows) {
        powershell("[Console]::InputEncoding=[Text.UTF8Encoding]::new($false);Set-Clipboard -Value ([Console]::In.ReadToEnd())")
    } else {
        cmd_sync("pbcopy")
    };
    let mut p = c.stdin(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    p.stdin.take().unwrap().write_all(texte.as_bytes()).map_err(|e| e.to_string())?;
    p.wait().map_err(|e| e.to_string())?;
    Ok(())
}

fn powershell(script: &str) -> std::process::Command {
    let mut c = cmd_sync("powershell");
    c.args(["-NoProfile", "-NonInteractive", "-Command", script]).stdin(Stdio::null());
    c
}

/// Montre un fichier dans le Finder ou l'Explorateur.
pub fn montrer(chemin: &str) -> Result<(), String> {
    #[cfg(windows)]
    let r = {
        use std::os::windows::process::CommandExt;
        // /select,"…" : les guillemets autour du chemin seul, l'Explorateur ne comprend pas ceux de Rust
        cmd_sync("explorer").raw_arg(format!("/select,\"{}\"", chemin.replace('/', "\\"))).spawn()
    };
    #[cfg(not(windows))]
    let r = cmd_sync("open").args(["-R", chemin]).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

/// Somme SHA-256 d'un fichier, en hexadécimal.
pub fn sha256(fichier: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(fichier)?;
    let mut h = ring::digest::Context::new(&ring::digest::SHA256);
    let mut tampon = vec![0u8; 1 << 16];
    loop {
        let n = std::io::Read::read(&mut f, &mut tampon)?;
        if n == 0 {
            break;
        }
        h.update(&tampon[..n]);
    }
    Ok(h.finish().as_ref().iter().map(|o| format!("{o:02x}")).collect())
}

/// Adresse MAC dans la sortie d'arp : « … at aa:bb:… on en0 » (Mac), « 192.168.1.1  aa-bb-…  dynamique » (Windows).
pub fn mac_dans_arp(sortie: &str, adresse: &str) -> Option<String> {
    if let Some(reste) = sortie.split(" at ").nth(1) {
        return reste.split_whitespace().next().map(str::to_owned);
    }
    sortie.lines().find_map(|l| {
        let mut p = l.split_whitespace();
        (p.next() == Some(adresse)).then(|| p.next().map(|m| m.replace('-', ":"))).flatten()
    })
}

/// Ferme locale sous Windows : un processus de l'app, sans service. Son entrée standard est tenue par l'app ; fermée
/// (app quittée ou plantée), la ferme s'arrête poliment avec ses sessions (scx_device::systeme).
#[cfg(windows)]
pub mod ferme {
    use std::path::Path;
    use std::process::{Child, Stdio};
    use std::sync::Mutex;

    static FERME: Mutex<Option<Child>> = Mutex::new(None);

    /// Ce PC est aussi un serveur (installer/windows.ps1) : sa ferme est une tâche planifiée, l'app ne la mène pas.
    pub fn service() -> bool {
        std::env::var_os("USERPROFILE").is_some_and(|p| Path::new(&p).join("ios-ferme").join("service").is_file())
    }

    pub fn active() -> bool {
        if service() {
            return std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], 8700).into(), std::time::Duration::from_millis(500)).is_ok();
        }
        FERME.lock().unwrap().as_mut().is_some_and(|f| matches!(f.try_wait(), Ok(None)))
    }

    pub fn demarrer(scx: &Path, config: &Path, ipa: &Path, jeton: &str, journal: &Path) -> Result<(), String> {
        arreter();
        let sortie = std::fs::File::create(journal).map_err(|e| e.to_string())?;
        let enfant = super::cmd_sync(scx)
            .arg("ferme")
            .arg(config)
            .args(["--port", "8700", "--ecoute", "127.0.0.1", "--ipa-wda"])
            .arg(ipa)
            .env("SCX_JETON", jeton)
            .env("SCX_ARRET_ENTREE", "1")
            .stdin(Stdio::piped())
            .stdout(sortie.try_clone().map_err(|e| e.to_string())?)
            .stderr(sortie)
            .spawn()
            .map_err(|e| format!("scx pas lancé : {e}"))?;
        *FERME.lock().unwrap() = Some(enfant);
        Ok(())
    }

    /// Demande l'arrêt et l'attend (10 s au plus, puis tuée).
    pub fn arreter() {
        let Some(mut f) = FERME.lock().unwrap().take() else { return };
        drop(f.stdin.take());
        for _ in 0..100 {
            if !matches!(f.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = f.kill();
        let _ = f.wait();
    }
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn mac_lue_dans_arp() {
        assert_eq!(mac_dans_arp("? (192.168.1.1) at 8c:97:ea:1:2:3 on en0 ifscope [ethernet]", "192.168.1.1").as_deref(), Some("8c:97:ea:1:2:3"));
        let win = "\r\nInterface : 192.168.1.30 --- 0x5\r\n  Adresse Internet      Adresse physique      Type\r\n  192.168.1.1           8c-97-ea-01-02-03     dynamique\r\n";
        assert_eq!(mac_dans_arp(win, "192.168.1.1").as_deref(), Some("8c:97:ea:01:02:03"));
        assert_eq!(mac_dans_arp(win, "192.168.1.9"), None);
    }

    #[test]
    fn somme_connue() {
        let f = std::env::temp_dir().join(format!("scx-sha-{}", std::process::id()));
        std::fs::write(&f, "abc").unwrap();
        assert_eq!(sha256(&f).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        std::fs::remove_file(f).unwrap();
    }
}
