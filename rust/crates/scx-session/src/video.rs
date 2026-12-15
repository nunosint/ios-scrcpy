//! Le H.264 du WDA du fork (GET /h264 sur le port vidéo 9100) : les captures passent par l'encodeur matériel de
//! l'iPhone. WDA envoie déjà des messages au format du diffuseur (16 = codec, 0 = image clef, 1 = image).
//! Branché seulement quand quelqu'un regarde ; « K » demande une image clef, « R » une capture tout de suite.

use crate::diffusion::{Demande, Diffuseur};
use crate::h264::{annexb_sans_reordre, taille_annexb};
use crate::wda::PORT_VIDEO;
use idevice::provider::IdeviceProvider;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

const PAS_DE_H264: &str = "ce WDA ne sait pas faire de H.264 (WDA standard, pas le fork)";

#[derive(Clone, Copy)]
pub struct Reglages {
    pub debit: u64,
    pub echelle: u32,
    pub debit_vignette: u64,
    pub echelle_vignette: u32,
}

/// La vidéo de WDA : H.264 du fork avec --h264, sinon (ou si ce WDA est le standard) son MJPEG, comme la V1.
pub async fn source_wda(
    provider: Arc<dyn IdeviceProvider>,
    diffuseur: Arc<Diffuseur>,
    demandes: mpsc::UnboundedReceiver<Demande>,
    reglages: Reglages,
    h264: bool,
    mort: Arc<AtomicBool>,
    journal: impl Fn(String) + Send + Sync + 'static,
) {
    let demandes = if h264 {
        match source_h264(provider.clone(), diffuseur.clone(), demandes, reglages, mort.clone(), &journal).await {
            Some(d) => {
                journal("WDA standard (pas le fork) : vidéo MJPEG".into());
                d
            }
            None => return,
        }
    } else {
        demandes
    };
    source_mjpeg(provider, diffuseur, demandes, mort, &journal).await
}

/// Tourne tant que la session vit. `mort` passe à vrai quand l'iPhone coupe la connexion (WDA mort). Rend les
/// demandes si ce WDA ne sait pas faire de H.264 (WDA standard) : la vidéo passe alors au MJPEG.
pub async fn source_h264(
    provider: Arc<dyn IdeviceProvider>,
    diffuseur: Arc<Diffuseur>,
    mut demandes: mpsc::UnboundedReceiver<Demande>,
    reglages: Reglages,
    mort: Arc<AtomicBool>,
    journal: &(impl Fn(String) + Send + Sync + 'static),
) -> Option<mpsc::UnboundedReceiver<Demande>> {
    let mut vignette = false;
    let mut attente = Duration::from_millis(200);
    let mut sps = HashMap::new();
    const GRACE: Duration = Duration::from_secs(5);
    loop {
        if !diffuseur.regarde() {
            // personne : les demandes en attente n'ont plus d'objet, sauf le passage en vignette
            while let Ok(d) = demandes.try_recv() {
                if let Demande::Vignette(v) = d {
                    vignette = v;
                }
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        let (debit, echelle) = if vignette { (reglages.debit_vignette, reglages.echelle_vignette) } else { (reglages.debit, reglages.echelle) };
        let mut recu = false;
        let mut bascule = false;
        let essai: anyhow::Result<()> = async {
            let c = tokio::time::timeout(Duration::from_secs(10), provider.connect(PORT_VIDEO)).await??;
            let socket = c.get_socket().ok_or_else(|| anyhow::anyhow!("connexion vidéo sans socket"))?;
            let (mut lire, mut ecrire) = tokio::io::split(socket);
            ecrire.write_all(format!("GET /h264?debit={debit}&echelle={echelle} HTTP/1.1\r\nHost: wda\r\n\r\n").as_bytes()).await?;
            let mut tampon: Vec<u8> = Vec::with_capacity(1 << 20);
            let mut bloc = vec![0u8; 262144];
            let mut entete = false;
            let mut reglage: Option<Vec<u8>> = None;
            let mut seul_depuis: Option<Instant> = None;
            loop {
                tokio::select! {
                    n = lire.read(&mut bloc) => {
                        let n = n?;
                        if n == 0 { return Ok(()); }
                        recu = true;
                        tampon.extend_from_slice(&bloc[..n]);
                    }
                    d = demandes.recv() => {
                        match d {
                            Some(Demande::Clef) => { let _ = ecrire.write_all(b"KR").await; }
                            Some(Demande::Reveil) => { let _ = ecrire.write_all(b"R").await; }
                            Some(Demande::Vignette(v)) if v != vignette => {
                                vignette = v;
                                if (reglages.debit_vignette, reglages.echelle_vignette) != (reglages.debit, reglages.echelle) {
                                    bascule = true;
                                    return Ok(());
                                }
                            }
                            Some(_) => {}
                            None => return Ok(()),
                        }
                        continue;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                if diffuseur.regarde() {
                    seul_depuis = None;
                } else if seul_depuis.is_none() {
                    seul_depuis = Some(Instant::now());
                } else if seul_depuis.is_some_and(|t| t.elapsed() > GRACE) {
                    // plus personne : WDA rend son encodeur ; les images gardées deviennent périmées
                    diffuseur.oublier_images();
                    return Ok(());
                }
                if !entete {
                    let Some(i) = tampon.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                    if String::from_utf8_lossy(&tampon[..i]).contains("multipart") {
                        anyhow::bail!("{PAS_DE_H264}");
                    }
                    tampon.drain(..i + 4);
                    entete = true;
                }
                let mut debut = 0;
                while tampon.len() - debut >= 5 {
                    let n = u32::from_be_bytes(tampon[debut..debut + 4].try_into().unwrap()) as usize;
                    if tampon.len() - debut < 4 + n {
                        break;
                    }
                    let type_ = tampon[debut + 4];
                    let corps = &tampon[debut + 5..debut + 4 + n];
                    // les réglages partent avec la première image : sa taille, lue dedans, y est ajoutée
                    if type_ == 16 {
                        reglage = Some(corps.to_vec());
                        debut += 4 + n;
                        continue;
                    }
                    if let Some(c) = reglage.take() {
                        diffuseur.publier(16, &avec_taille(&c, corps));
                    }
                    if type_ == 0 {
                        diffuseur.publier(0, &annexb_sans_reordre(corps, &mut sps));
                    } else {
                        diffuseur.publier(type_, corps);
                    }
                    debut += 4 + n;
                }
                tampon.drain(..debut);
            }
        }
        .await;
        if let Err(e) = essai {
            if format!("{e:#}").contains(PAS_DE_H264) {
                return Some(demandes);
            }
            if attente == Duration::from_millis(200) {
                journal(format!("flux H.264 de WDA : {e:#}"));
            }
            let texte = format!("{e:#}").to_lowercase();
            if texte.contains("reset") || texte.contains("broken pipe") || texte.contains("refused") {
                mort.store(true, Ordering::Relaxed);
            }
        }
        if bascule {
            continue; // rebranchement voulu : tout de suite
        }
        if recu {
            attente = Duration::from_millis(200);
        } else {
            attente = (attente * 2).min(Duration::from_secs(3));
        }
        tokio::time::sleep(attente).await;
    }
}

/// Les réglages de WDA, avec la taille de l'image si celle-ci la donne.
fn avec_taille(reglage: &[u8], image: &[u8]) -> Vec<u8> {
    match (serde_json::from_slice::<serde_json::Value>(reglage), taille_annexb(image)) {
        (Ok(mut c), Some(t)) if c.is_object() => {
            c["taille"] = serde_json::json!(t);
            c.to_string().into_bytes()
        }
        _ => reglage.to_vec(),
    }
}

/// Les images JPEG entières d'un tampon MJPEG (de FFD8 à FFD9) ; le tampon garde la suite (un FFD8 coupé entre deux
/// paquets compris).
pub fn decouper_jpeg(tampon: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut images = Vec::new();
    loop {
        let Some(a) = tampon.windows(2).position(|w| w == [0xff, 0xd8]) else {
            // on garde le dernier octet : il peut être le début d'un FFD8
            let n = tampon.len();
            tampon.drain(..n.saturating_sub(1));
            return images;
        };
        let Some(b) = tampon[a + 2..].windows(2).position(|w| w == [0xff, 0xd9]).map(|b| b + a + 2) else {
            tampon.drain(..a);
            return images;
        };
        images.push(tampon[a..b + 2].to_vec());
        tampon.drain(..b + 2);
    }
}

/// Le flux MJPEG de WDA (port 9100), découpé en images JPEG (`source_wda` de la V1). Branché seulement quand
/// quelqu'un regarde : tant qu'un client est branché, WDA capture l'écran sans arrêt, même immobile ; débranché
/// quelques secondes après le départ du dernier spectateur. La cadence se règle par WDA (/visible, /cadence).
pub async fn source_mjpeg(
    provider: Arc<dyn IdeviceProvider>,
    diffuseur: Arc<Diffuseur>,
    mut demandes: mpsc::UnboundedReceiver<Demande>,
    mort: Arc<AtomicBool>,
    journal: &(impl Fn(String) + Send + Sync + 'static),
) {
    diffuseur.publier(16, br#"{"codec":"jpeg"}"#);
    let mut attente = Duration::from_millis(200);
    const GRACE: Duration = Duration::from_secs(5);
    loop {
        if !diffuseur.regarde() {
            while demandes.try_recv().is_ok() {}
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        let mut recu = false;
        let essai: anyhow::Result<()> = async {
            let c = tokio::time::timeout(Duration::from_secs(10), provider.connect(PORT_VIDEO)).await??;
            let socket = c.get_socket().ok_or_else(|| anyhow::anyhow!("connexion vidéo sans socket"))?;
            let (mut lire, mut ecrire) = tokio::io::split(socket);
            ecrire.write_all(b"GET / HTTP/1.1\r\nHost: wda\r\n\r\n").await?;
            let mut tampon: Vec<u8> = Vec::with_capacity(1 << 20);
            let mut bloc = vec![0u8; 262144];
            let mut seul_depuis: Option<Instant> = None;
            loop {
                tokio::select! {
                    n = lire.read(&mut bloc) => {
                        let n = n?;
                        if n == 0 { return Ok(()); }
                        recu = true;
                        tampon.extend_from_slice(&bloc[..n]);
                        for image in decouper_jpeg(&mut tampon) {
                            diffuseur.publier(0, &image);
                        }
                    }
                    d = demandes.recv() => match d {
                        // un toucher : une capture tout de suite (le WDA du fork le comprend, l'autre l'ignore)
                        Some(Demande::Reveil) => { let _ = ecrire.write_all(b"R").await; }
                        Some(_) => {}
                        None => return Ok(()),
                    },
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                if diffuseur.regarde() {
                    seul_depuis = None;
                } else if seul_depuis.is_none() {
                    seul_depuis = Some(Instant::now());
                } else if seul_depuis.is_some_and(|t| t.elapsed() > GRACE) {
                    return Ok(()); // plus personne : en se débranchant, WDA cesse de capturer
                }
            }
        }
        .await;
        if let Err(e) = essai {
            if attente == Duration::from_millis(200) {
                journal(format!("flux MJPEG de WDA : {e:#}"));
            }
            let texte = format!("{e:#}").to_lowercase();
            if texte.contains("reset") || texte.contains("broken pipe") || texte.contains("refused") {
                mort.store(true, Ordering::Relaxed);
            }
        }
        attente = if recu { Duration::from_millis(200) } else { (attente * 2).min(Duration::from_secs(3)) };
        tokio::time::sleep(attente).await;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn images_jpeg_decoupees() {
        let mut t = b"--fin\r\nContent-Type: image/jpeg\r\n\r\n\xff\xd8AB\xff\xd9\r\n--fin\r\n\xff\xd8C".to_vec();
        let i = super::decouper_jpeg(&mut t);
        assert_eq!(i, [b"\xff\xd8AB\xff\xd9".to_vec()]);
        assert_eq!(t, b"\xff\xd8C", "l'image commencée attend la suite");
        t.extend_from_slice(b"D\xff\xd9\xff");
        assert_eq!(super::decouper_jpeg(&mut t), [b"\xff\xd8CD\xff\xd9".to_vec()]);
        assert_eq!(t, [0xff], "un FFD8 coupé entre deux paquets est gardé");
        t.push(0xd8);
        assert!(super::decouper_jpeg(&mut t).is_empty());
        assert_eq!(t, [0xff, 0xd8]);
    }
}
