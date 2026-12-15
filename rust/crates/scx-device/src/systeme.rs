//! Ce qui change d'un système à l'autre : dossier personnel, arrêt poli, processus. Unix passe par les signaux ;
//! Windows n'en a pas : une session (ou une ferme) s'y arrête quand son entrée standard se ferme.

/// Posée par celui qui lance une session ou une ferme sous Windows : la fin de l'entrée standard demande l'arrêt.
/// Elle se ferme aussi quand le parent meurt : jamais de session orpheline qui garde le port.
pub const ARRET_PAR_ENTREE: &str = "SCX_ARRET_ENTREE";

/// À appeler au tout début de `main`. Windows n'a pas de HOME : tout le code range ses fichiers d'après lui.
pub fn preparer() {
    #[cfg(windows)]
    if std::env::var_os("HOME").is_none_or(|h| h.is_empty())
        && let Some(profil) = std::env::var_os("USERPROFILE")
    {
        // SAFETY : début de main, aucun autre fil ne lit l'environnement.
        unsafe { std::env::set_var("HOME", profil) };
    }
}

/// Attend qu'on demande l'arrêt : Ctrl+C, SIGTERM (Unix), ou entrée standard fermée (si demandé).
pub async fn arret_demande() -> std::io::Result<()> {
    let (fini, attente) = tokio::sync::oneshot::channel::<()>();
    // garde « fini » en vie quand l'entrée ne compte pas : l'attente ne finit alors jamais
    let mut _garde = None;
    if std::env::var_os(ARRET_PAR_ENTREE).is_some() {
        // un fil à part : la lecture de l'entrée bloque, et tokio attendrait la sienne pour quitter
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
            let _ = fini.send(());
        });
    } else {
        _garde = Some(fini);
    }
    #[cfg(unix)]
    let mut terme = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    #[cfg(unix)]
    let terme = async { terme.recv().await; };
    #[cfg(not(unix))]
    let terme = std::future::pending::<()>();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terme => {}
        _ = attente => {}
    }
    Ok(())
}

/// Nom et arguments d'un processus en cours (vide s'il n'existe pas).
pub fn ligne_de_commande(pid: u32) -> String {
    #[cfg(unix)]
    let sortie = std::process::Command::new("ps").args(["-o", "args=", "-p", &pid.to_string()]).output();
    #[cfg(not(unix))]
    let sortie = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &format!("(Get-CimInstance Win32_Process -Filter 'ProcessId={pid}').CommandLine")])
        .stdin(std::process::Stdio::null())
        .output();
    sortie.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default()
}

/// Demande l'arrêt d'un processus par son numéro (Windows : arrêté net, il n'y a pas d'arrêt poli par numéro).
pub fn arreter(pid: u32) {
    #[cfg(unix)]
    let _ = std::process::Command::new("kill").args(["-TERM", &pid.to_string()]).status();
    #[cfg(not(unix))]
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Nom de cette machine sur le réseau.
pub fn nom_reseau() -> String {
    #[cfg(unix)]
    {
        let mut tampon = [0u8; 256];
        // SAFETY : gethostname écrit au plus la taille donnée dans le tampon.
        let n = unsafe { libc::gethostname(tampon.as_mut_ptr().cast(), tampon.len()) };
        if n != 0 {
            return String::new();
        }
        let fin = tampon.iter().position(|&c| c == 0).unwrap_or(tampon.len());
        String::from_utf8_lossy(&tampon[..fin]).trim().to_owned()
    }
    #[cfg(not(unix))]
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

#[cfg(test)]
mod essais {
    #[test]
    fn processus_courant_retrouve() {
        assert!(super::ligne_de_commande(std::process::id()).contains("scx_device"));
        assert!(!super::nom_reseau().is_empty());
    }
}
