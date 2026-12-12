//! Essai : profil d'équipe (identifiant générique, certificat de l'identifiant Apple), comme l'app.
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let v = scx_apple::identifiant::profil_wda().await?;
    println!("{} {} expire {}", v["nom"], v["identifiant"], v["expire"]);
    Ok(())
}
