//! Adresses https des sessions et du site par Tailscale Serve (« https » de ferme.json) : le port P de la machine
//! est servi sur https://<machine>.<tailnet>.ts.net:P+écart (tailnet seulement). Sans https, un navigateur refuse
//! d'afficher dans la page https du site un direct en http.

use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::sync::Mutex;

/// Ce qui est déjà servi par ce processus (port public → port local) : pas d'appel à tailscale pour rien.
static FAITS: Mutex<Option<HashMap<u16, u16>>> = Mutex::new(None);

/// Tailscale n'accepte qu'un changement à la fois ; les iPhones démarrent ensemble.
static UN_A_LA_FOIS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Sert http://127.0.0.1:local sur https:public. Sans les droits (pas « operator » de Tailscale), réessaie par
/// sudo -n ; sinon l'erreur dit quoi faire.
pub async fn servir(public: u16, local: u16) -> Result<()> {
    if FAITS.lock().unwrap().get_or_insert_default().get(&public) == Some(&local) {
        return Ok(());
    }
    let _tour = UN_A_LA_FOIS.lock().await;
    // un tailscale muet ne doit pas retenir les autres iPhones
    tokio::time::timeout(std::time::Duration::from_secs(15), ouvrir(public, local)).await.context("tailscale muet depuis 15 s")?
}

async fn ouvrir(public: u16, local: u16) -> Result<()> {
    let args = ["serve", "--bg", &format!("--https={public}"), &format!("http://127.0.0.1:{local}")];
    let mut sortie = tokio::process::Command::new("tailscale").args(args).kill_on_drop(true).output().await.context("tailscale absent")?;
    // Tailscale refuse deux changements de config à la fois (« Another client is changing the serve config; please
    // try again ») : le site et les iPhones s'ouvrent ensemble au démarrage (serveur1, 2026-12-13). Jusqu'à 5 essais.
    for essai in 0..5 {
        if sortie.status.success() {
            break;
        }
        if essai > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(400 + 300 * essai)).await;
        }
        // Windows : pas de sudo -n, et le compte de la ferme a déjà le droit
        let mut commande = if cfg!(windows) {
            tokio::process::Command::new("tailscale")
        } else {
            let mut c = tokio::process::Command::new("sudo");
            c.args(["-n", "tailscale"]);
            c
        };
        sortie = commande.args(args).kill_on_drop(true).output().await.context("tailscale serve")?;
        if !String::from_utf8_lossy(&sortie.stderr).contains("try again") {
            break;
        }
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
