//! Le presse-papiers de l'ordinateur (`presse_papiers_ordinateur` de la V1) : pbpaste/pbcopy sur macOS,
//! wl-paste/wl-copy sous Wayland, xclip sous X11, PowerShell sous Windows.

use anyhow::{Context, Result, bail};
use std::io::Write;
use std::process::{Command, Stdio};

/// (commande de lecture, commande d'écriture) pour ce système.
pub fn commandes(systeme: &str, wayland: bool) -> (Vec<&'static str>, Vec<&'static str>) {
    match systeme {
        "macos" => (vec!["pbpaste"], vec!["pbcopy"]),
        // UTF-8 des deux côtés : sinon PowerShell et clip abîment les accents
        "windows" => (
            vec!["powershell", "-NoProfile", "-Command", "[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false);[Console]::Out.Write((Get-Clipboard -Raw))"],
            vec!["powershell", "-NoProfile", "-Command", "[Console]::InputEncoding=[Text.UTF8Encoding]::new($false);Set-Clipboard -Value ([Console]::In.ReadToEnd())"],
        ),
        _ if wayland => (vec!["wl-paste", "-n"], vec!["wl-copy"]),
        _ => (vec!["xclip", "-o", "-selection", "clipboard"], vec!["xclip", "-selection", "clipboard"]),
    }
}

fn les_commandes() -> (Vec<&'static str>, Vec<&'static str>) {
    commandes(std::env::consts::OS, std::env::var_os("WAYLAND_DISPLAY").is_some())
}

/// Le texte du presse-papiers de l'ordinateur.
pub fn lire() -> Result<String> {
    let (c, _) = les_commandes();
    let sortie = Command::new(c[0]).args(&c[1..]).stdin(Stdio::null()).output().with_context(|| format!("{} introuvable", c[0]))?;
    Ok(String::from_utf8_lossy(&sortie.stdout).into_owned())
}

/// Écrit `texte` dans le presse-papiers de l'ordinateur.
pub fn ecrire(texte: &str) -> Result<()> {
    let (_, c) = les_commandes();
    let mut p = Command::new(c[0])
        .args(&c[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("{} introuvable", c[0]))?;
    p.stdin.take().context("entrée de la commande")?.write_all(texte.as_bytes())?;
    // wl-copy et xclip restent en arrière-plan pour servir le texte : on n'attend que leur premier processus
    let statut = p.wait()?;
    if !statut.success() {
        bail!("{} a échoué ({statut})", c[0]);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn commandes_par_systeme() {
        assert_eq!(super::commandes("macos", false), (vec!["pbpaste"], vec!["pbcopy"]));
        assert_eq!(super::commandes("linux", true).1, ["wl-copy"]);
        assert_eq!(super::commandes("linux", false).0, ["xclip", "-o", "-selection", "clipboard"]);
        // pas « clip » : il abîme les accents
        assert!(super::commandes("windows", false).1.iter().any(|a| a.contains("UTF8") && a.contains("Set-Clipboard")));
    }
}
