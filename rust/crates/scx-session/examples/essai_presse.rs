//! Essai, pas livré : lit (ou écrit) le presse-papiers d'un iPhone par CoreDevice, en USB ou en Wi-Fi.
//! essai_presse <udid> [texte à écrire]

use idevice::usbmuxd::{UsbmuxdAddr, UsbmuxdConnection};
use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let udid = a.get(1).cloned().unwrap_or_default();
    let mut u = UsbmuxdConnection::default().await?;
    let d = u.get_devices().await?.into_iter().find(|d| d.udid == udid).ok_or_else(|| anyhow::anyhow!("iPhone absent d'usbmuxd"))?;
    eprintln!("connexion : {:?}", d.connection_type);
    let p: Arc<dyn idevice::provider::IdeviceProvider> = Arc::new(d.to_provider(UsbmuxdAddr::default(), "scx"));
    let doigt = scx_session::doigt::demarrer(p, true).await?;
    if let Some(t) = a.get(2) {
        doigt.presse_ecrire(t).await?;
        println!("écrit");
    } else {
        println!("{}", doigt.presse_lire().await?);
    }
    Ok(())
}
