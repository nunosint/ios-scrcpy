//! Adresses https des sessions et du site par Tailscale Serve (« https » de ferme.json) : le port P de la machine
//! est servi sur https://<machine>.<tailnet>.ts.net:P+écart (tailnet seulement). Sans https, un navigateur refuse
//! d'afficher dans la page https du site un direct en http.

use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::sync::Mutex;

/// Ce qui est déjà servi par ce processus (port public → port local) : pas d'appel à tailscale pour rien.
static FAITS: Mutex<Option<HashMap<u16, u16>>> = Mutex::new(None);

/// Sert http://127.0.0.1:local sur https:public. Sans les droits (pas « operator » de Tailscale), réessaie par
/// sudo -n ; sinon l'erreur dit quoi faire.
pub async fn servir(public: u16, local: u16) -> Result<()> {
    if FAITS.lock().unwrap().get_or_insert_default().get(&public) == Some(&local) {
        return Ok(());
    }
    let args = ["serve", "--bg", &format!("--https={public}"), &format!("http://127.0.0.1:{local}")];
    let mut sortie = tokio::process::Command::new("tailscale").args(args).output().await.context("tailscale absent")?;
    if !sortie.status.success() {
        sortie = tokio::process::Command::new("sudo").arg("-n").arg("tailscale").args(args).output().await.context("sudo")?;
    }
    if !sortie.status.success() {
        bail!(
            "tailscale serve refusé ({}) : sudo tailscale set --operator=$USER sur la machine",
            String::from_utf8_lossy(&sortie.stderr).lines().next().unwrap_or("").trim()
        );
    }
    FAITS.lock().unwrap().get_or_insert_default().insert(public, local);
    Ok(())
}
