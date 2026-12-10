//! Captures d'écran par CoreDevice (`screencaptureservice`, PNG) : la vidéo du mode « captures » (~1 i/s, sans
//! WDA) et les captures de la page quand WDA ne filme pas. Le service coupe sa connexion après deux ou trois
//! captures : une connexion par capture, dans un tunnel gardé d'une capture à l'autre.

use crate::diffusion::{Demande, Diffuseur};
use crate::doigt::{self, Tunnel};
use anyhow::{Result, anyhow};
use idevice::ReadWrite;
use idevice::provider::IdeviceProvider;
use idevice::services::core_device::{ImageFormat, ScreenCaptureServiceClient};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

type Rw = Box<dyn ReadWrite + 'static>;

pub struct Ecran {
    provider: Arc<dyn IdeviceProvider>,
    tunnel: tokio::sync::Mutex<Option<Tunnel>>,
}

impl Ecran {
    pub fn nouveau(provider: Arc<dyn IdeviceProvider>) -> Self {
        Ecran { provider, tunnel: tokio::sync::Mutex::new(None) }
    }

    /// Une capture PNG de l'écran ; le tunnel est refait une fois s'il a lâché.
    pub async fn png(&self) -> Result<Vec<u8>> {
        let mut t = self.tunnel.lock().await;
        for essai in 0..2 {
            if t.is_none() {
                *t = Some(tokio::time::timeout(Duration::from_secs(30), doigt::tunnel(&*self.provider)).await.map_err(|_| anyhow!("tunnel : pas de réponse"))??);
            }
            let tunnel = t.as_mut().unwrap();
            let r = async {
                let mut s = doigt::relier::<ScreenCaptureServiceClient<Rw>>(tunnel).await?;
                s.take_screenshot(None, ImageFormat::Png).await
            };
            match tokio::time::timeout(Duration::from_secs(20), r).await {
                Ok(Ok(png)) => return Ok(png),
                Ok(Err(e)) if essai == 1 => return Err(anyhow!("capture CoreDevice : {e:?}")),
                Err(_) if essai == 1 => return Err(anyhow!("capture CoreDevice : pas de réponse en 20 s")),
                _ => *t = None,
            }
        }
        unreachable!()
    }
}

/// La vidéo du mode « captures » : une capture toutes les 1/ips s tant que quelqu'un regarde ; un toucher
/// (« réveil ») en déclenche une tout de suite.
pub async fn source(
    ecran: Arc<Ecran>,
    diffuseur: Arc<Diffuseur>,
    mut demandes: mpsc::UnboundedReceiver<Demande>,
    ips: f64,
    journal: impl Fn(String) + Send + Sync + 'static,
) {
    // JPEG réduit plutôt que le PNG d'iOS en pleine taille (3 à 9 Mo l'image, ~37 Mbit/s à 0,6 i/s)
    diffuseur.publier(16, br#"{"codec":"jpeg"}"#);
    let periode = Duration::from_secs_f64(1.0 / ips.clamp(0.05, 10.0));
    let mut erreurs = 0u32;
    loop {
        if !diffuseur.regarde() {
            while let Ok(d) = demandes.try_recv() {
                let _ = d;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        let debut = Instant::now();
        match ecran.png().await {
            Ok(png) => match tokio::task::spawn_blocking(move || en_jpeg(&png)).await {
                Ok(Ok(jpeg)) => {
                    if erreurs > 0 {
                        diffuseur.annoncer("", 0);
                    }
                    erreurs = 0;
                    diffuseur.publier(0, &jpeg);
                }
                Ok(Err(e)) => journal(format!("capture illisible : {e:#}")),
                Err(e) => journal(format!("conversion de la capture : {e}")),
            },
            Err(e) => {
                erreurs += 1;
                if erreurs == 1 || erreurs.is_multiple_of(30) {
                    journal(format!("{e:#}"));
                    diffuseur.annoncer(&format!("Captures CoreDevice : {e:#}"), 0);
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
        // attente jusqu'à la prochaine, écourtée par un toucher (l'écran a bougé ~300 ms plus tard)
        let echeance = tokio::time::Instant::from_std(debut + periode);
        let fin = tokio::time::sleep_until(echeance);
        tokio::pin!(fin);
        loop {
            tokio::select! {
                _ = &mut fin => break,
                d = demandes.recv() => match d {
                    Some(Demande::Reveil) => {
                        let tot = tokio::time::Instant::now() + Duration::from_millis(300);
                        if tot < fin.deadline() {
                            fin.as_mut().reset(tot);
                        }
                    }
                    Some(_) => {}
                    None => return,
                },
            }
        }
    }
}

/// Largeur des images du mode captures (assez pour lire l'écran, ~100 à 200 Ko en JPEG).
pub const LARGEUR_CAPTURES: u32 = 720;

/// Une capture PNG d'iOS en JPEG de LARGEUR_CAPTURES px de large au plus (proportions gardées).
pub fn en_jpeg(png: &[u8]) -> Result<Vec<u8>> {
    let mut i = image::load_from_memory(png)?;
    if i.width() > LARGEUR_CAPTURES {
        let h = (i.height() as u64 * LARGEUR_CAPTURES as u64 / i.width() as u64) as u32;
        i = i.resize_exact(LARGEUR_CAPTURES, h.max(1), image::imageops::FilterType::Triangle);
    }
    let mut sortie = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut sortie, 75).encode_image(&i.to_rgb8())?;
    Ok(sortie)
}

#[cfg(test)]
mod essais_jpeg {
    #[test]
    fn capture_reduite_en_jpeg() {
        let mut png = Vec::new();
        image::RgbImage::from_pixel(1080, 2340, image::Rgb([200, 100, 50]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let jpeg = super::en_jpeg(&png).unwrap();
        let i = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((i.width(), i.height()), (720, 1560));
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
    }
}
