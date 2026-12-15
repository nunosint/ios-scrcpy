//! `scx relancer-usb` : relance la prise USB d'un iPhone, comme un débranchement-rebranchement (`relancer_usb` de
//! la V1). Linux : le port est coupé puis rétabli (/sys/bus/usb/devices/*/port/disable), sinon « authorized ».
//! macOS : `usb-reset` (usb_reset.c, USBDeviceReEnumerate), compilé au premier usage. Root par sudo.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};

/// Le numéro de série USB d'un iPhone : son UDID sans tirets, en majuscules.
pub fn serie_usb(udid: &str) -> String {
    udid.replace('-', "").to_uppercase()
}

/// L'appareil USB de ce numéro de série sous `racine` (/sys/bus/usb/devices) : (nom, chemin).
pub fn appareil_sysfs(racine: &Path, serie: &str) -> Option<(String, PathBuf)> {
    let mut trouves: Vec<(String, PathBuf)> = std::fs::read_dir(racine)
        .ok()?
        .flatten()
        .filter(|e| {
            std::fs::read_to_string(e.path().join("serial")).is_ok_and(|s| s.trim().eq_ignore_ascii_case(serie))
        })
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    trouves.sort();
    trouves.into_iter().next()
}

/// Ce qu'il faut écrire, dans l'ordre : (fichier, valeur, pause après).
pub fn plan_linux(appareil: &Path) -> Vec<(PathBuf, &'static str)> {
    // Couper puis rétablir le port : vrai débranchement, l'iPhone revient en ~2 s (usbmuxd le revoit).
    // « authorized » seul le laisse sur place : usbmuxd ne le reprend qu'après ~60 s.
    let port = appareil.join("port").join("disable");
    if let Ok(port) = std::fs::canonicalize(&port) {
        return vec![(port.clone(), "1"), (port, "0")];
    }
    let autorise = appareil.join("authorized");
    vec![(autorise.clone(), "0"), (autorise, "1")]
}

/// Comment devenir root : rien (déjà root), sudo (terminal : il demande le mot de passe), sudo -n (sans mot de
/// passe), ou None (impossible hors terminal).
fn sudo() -> Option<Vec<&'static str>> {
    #[cfg(unix)] // SAFETY: geteuid n'a pas d'effet de bord.
    if unsafe { libc::geteuid() } == 0 {
        return Some(vec![]);
    }
    if std::io::stdin().is_terminal() {
        return Some(vec!["sudo"]);
    }
    let sans_mot_de_passe = Command::new("sudo").args(["-n", "true"]).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    sans_mot_de_passe.then(|| vec!["sudo", "-n"])
}

fn ecrire_root(sudo: &[&str], fichier: &Path, valeur: &str) -> Result<()> {
    if sudo.is_empty() {
        return std::fs::write(fichier, valeur).with_context(|| format!("écriture de {}", fichier.display()));
    }
    let mut enfant = Command::new(sudo[0])
        .args(&sudo[1..])
        .arg("tee")
        .arg(fichier)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("sudo")?;
    use std::io::Write;
    enfant.stdin.take().context("sudo sans entrée")?.write_all(valeur.as_bytes())?;
    let sortie = enfant.wait_with_output()?;
    if !sortie.status.success() {
        bail!("échec : {}", String::from_utf8_lossy(&sortie.stderr).trim());
    }
    Ok(())
}

/// L'outil macOS, compilé depuis le source gardé dans le programme (cc : outils de ligne de commande d'Xcode).
#[cfg(target_os = "macos")]
fn outil_mac() -> Result<PathBuf> {
    const SOURCE: &str = include_str!("../../scx-ferme/src/usb_reset.c");
    let dossier = scx_ferme::chemin("~/.local/share/scx");
    let outil = dossier.join("usb-reset");
    let source = dossier.join("usb_reset.c");
    if outil.exists() && std::fs::read_to_string(&source).is_ok_and(|s| s == SOURCE) {
        return Ok(outil);
    }
    std::fs::create_dir_all(&dossier)?;
    std::fs::write(&source, SOURCE)?;
    let r = Command::new("cc")
        .args(["-O2", "-framework", "IOKit", "-framework", "CoreFoundation"])
        .arg(&source)
        .arg("-o")
        .arg(&outil)
        .output()
        .context("cc introuvable (xcode-select --install)")?;
    if !r.status.success() {
        bail!("construction de usb-reset impossible : {}", String::from_utf8_lossy(&r.stderr).trim());
    }
    Ok(outil)
}

/// Relance la prise USB. `a_sec` : dit seulement ce qui serait fait.
pub fn relancer(udid: &str, a_sec: bool) -> Result<String> {
    let serie = serie_usb(udid);
    if serie.len() < 20 {
        bail!("UDID invalide : {udid}");
    }
    let Some(sudo) = (if a_sec { Some(vec!["sudo"]) } else { sudo() }) else {
        bail!("sudo demande un mot de passe : lance scx relancer-usb depuis un terminal");
    };
    #[cfg(target_os = "linux")]
    {
        let Some((nom, chemin)) = appareil_sysfs(Path::new("/sys/bus/usb/devices"), &serie) else {
            bail!("aucun iPhone avec ce numéro sur l'USB");
        };
        let plan = plan_linux(&chemin);
        if a_sec {
            let etapes: Vec<String> = plan.iter().map(|(f, v)| format!("{v} dans {}", f.display())).collect();
            return Ok(format!("à sec : {nom} ({}) : écrirait {}", chemin.display(), etapes.join(", puis ")));
        }
        for (fichier, valeur) in &plan {
            ecrire_root(&sudo, fichier, valeur)?;
            std::thread::sleep(Duration::from_secs(1));
        }
        let comment = if plan[0].0.ends_with("disable") { "port coupé puis rétabli" } else { "autorisation retirée puis rendue" };
        Ok(format!("relancé : {nom} ({comment})"))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (ecrire_root, plan_linux, appareil_sysfs, Duration::ZERO);
        if a_sec {
            return Ok(format!("à sec : sudo ~/.local/share/scx/usb-reset {serie} (USBDeviceReEnumerate)"));
        }
        let outil = outil_mac()?;
        let r = Command::new(sudo.first().copied().unwrap_or("env"))
            .args(sudo.iter().skip(1))
            .arg(&outil)
            .arg(&serie)
            .output()
            .context("usb-reset")?;
        Ok(format!("{}{}", String::from_utf8_lossy(&r.stdout), String::from_utf8_lossy(&r.stderr)).trim().to_owned())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (sudo, ecrire_root, plan_linux, appareil_sysfs, Duration::ZERO);
        bail!("relance de la prise USB indisponible sur ce système (débranche et rebranche l'iPhone)")
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn serie_depuis_udid() {
        assert_eq!(serie_usb("00008101-001914840e30001E"), "00008101001914840E30001E");
    }

    #[test]
    fn appareil_et_plan() {
        let racine = std::env::temp_dir().join(format!("scx-sysfs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&racine);
        let iphone = racine.join("1-2");
        let autre = racine.join("1-3");
        std::fs::create_dir_all(&iphone).unwrap();
        std::fs::create_dir_all(&autre).unwrap();
        std::fs::write(iphone.join("serial"), "00008101001914840e30001e\n").unwrap();
        std::fs::write(autre.join("serial"), "AUTRE\n").unwrap();
        let (nom, chemin) = appareil_sysfs(&racine, "00008101001914840E30001E").unwrap();
        assert_eq!((nom.as_str(), &chemin), ("1-2", &iphone));
        assert!(appareil_sysfs(&racine, "INCONNU").is_none());
        // sans port à couper : « authorized », 0 puis 1
        assert_eq!(plan_linux(&chemin), vec![(iphone.join("authorized"), "0"), (iphone.join("authorized"), "1")]);
        // avec un port (lien vers le port du concentrateur) : disable, 1 puis 0
        let port = racine.join("port1-2");
        std::fs::create_dir_all(&port).unwrap();
        std::fs::write(port.join("disable"), "0").unwrap();
        std::os::unix::fs::symlink(&port, iphone.join("port")).unwrap();
        let disable = std::fs::canonicalize(port.join("disable")).unwrap();
        assert_eq!(plan_linux(&chemin), vec![(disable.clone(), "1"), (disable, "0")]);
        let _ = std::fs::remove_dir_all(&racine);
    }
}
