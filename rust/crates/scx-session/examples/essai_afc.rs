//! Essai, pas livré : dépose un fichier dans /var/mobile/Media de l'iPhone branché (AFC, USB).
//! essai_afc <fichier local> <chemin distant sous Media>

use idevice::{afc::{opcode::AfcFopenMode, AfcClient}, IdeviceService};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let tels = scx_device::lister().await?;
    let tel = tels.first().ok_or_else(|| anyhow::anyhow!("aucun iPhone branché"))?;
    let p = tel.provider();
    let mut afc = AfcClient::connect(&*p).await?;
    let distant = a[2].clone();
    if let Some((d, _)) = distant.rsplit_once('/') {
        let _ = afc.mk_dir(d.to_owned()).await;
    }
    let donnees = std::fs::read(&a[1])?;
    let mut fd = afc.open(distant.clone(), AfcFopenMode::WrOnly).await?;
    fd.write_entire(&donnees).await?;
    fd.close().await?;
    println!("{} octets → Media/{distant}", donnees.len());
    Ok(())
}
