//! Le son de l'iPhone pour la page (bouton « Son », `GET /son`) : la session audio du DisplayService de
//! CoreDevice (AAC-ELD 48 kHz stéréo, 480 échantillons par trame), décodée ici par libfdk-aac (compilée depuis
//! ses sources avec la crate, rien à installer, macOS comme Linux), puis envoyée en messages
//! [longueur sur 4 octets][PCM s16 48 kHz stéréo], comme la session Python.
//!
//! CoreDevice donne le son sans passer par les haut-parleurs : il s'entend même volume à zéro. La session audio
//! est ouverte à la demande et fermée 30 s après le départ du dernier auditeur ; en mode vidéo coredevice elle
//! reste ouverte (`permanent`), sur le même identifiant que la vidéo, comme Xcode.

use crate::coredevice::{self, Genre};
use crate::doigt;
use crate::rtp;
use anyhow::{Result, anyhow, bail};
use bytes::Bytes;
use fdk_aac_sys as fdk;
use idevice::provider::IdeviceProvider;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};

/// AudioSpecificConfig de l'iPhone (AAC-ELD, 48 kHz, stéréo), frameLengthFlag mis : les trames font 480
/// échantillons (l'iPhone annonce F8 E6 40 00 mais encode en 480).
pub const ASC_ELD_480: [u8; 4] = [0xf8, 0xe6, 0x50, 0x00];
const APRES_DERNIER: Duration = Duration::from_secs(30);
/// ni RTP ni rapport d'émission (envoyé chaque seconde) : la session audio est refaite
const SILENCE: Duration = Duration::from_secs(5);

/// Décodeur AAC (libfdk-aac) : une trame brute → PCM s16 entrelacé.
pub struct Aac {
    h: fdk::HANDLE_AACDECODER,
    pcm: Vec<i16>,
}

// La poignée n'est utilisée que par la tâche qui la possède.
unsafe impl Send for Aac {}

impl Aac {
    pub fn nouveau(asc: &[u8]) -> Result<Self> {
        let h = unsafe { fdk::aacDecoder_Open(fdk::TRANSPORT_TYPE_TT_MP4_RAW, 1) };
        if h.is_null() {
            bail!("décodeur AAC : ouverture refusée");
        }
        let d = Aac { h, pcm: vec![0; 8 * 2048] };
        let mut conf = asc.to_vec();
        let mut p = conf.as_mut_ptr();
        let n = conf.len() as fdk::UINT;
        let r = unsafe { fdk::aacDecoder_ConfigRaw(d.h, &mut p, &n) };
        if r != fdk::AAC_DECODER_ERROR_AAC_DEC_OK {
            bail!("décodeur AAC : configuration refusée ({r:#x})");
        }
        Ok(d)
    }

    /// Une trame AAC → ses échantillons PCM s16 entrelacés, en octets petit-boutistes.
    pub fn decoder(&mut self, trame: &[u8]) -> Result<Vec<u8>> {
        let mut p = trame.as_ptr() as *mut u8;
        let n = trame.len() as fdk::UINT;
        let mut restant = n;
        let r = unsafe { fdk::aacDecoder_Fill(self.h, &mut p, &n, &mut restant) };
        if r != fdk::AAC_DECODER_ERROR_AAC_DEC_OK {
            bail!("trame AAC refusée ({r:#x})");
        }
        let r = unsafe { fdk::aacDecoder_DecodeFrame(self.h, self.pcm.as_mut_ptr(), self.pcm.len() as fdk::INT, 0) };
        if r == fdk::AAC_DECODER_ERROR_AAC_DEC_NOT_ENOUGH_BITS {
            return Ok(Vec::new());
        }
        if r != fdk::AAC_DECODER_ERROR_AAC_DEC_OK {
            bail!("trame AAC non décodée ({r:#x})");
        }
        let info = unsafe { &*fdk::aacDecoder_GetStreamInfo(self.h) };
        let n = (info.frameSize.max(0) * info.numChannels.max(0)) as usize;
        let mut o = Vec::with_capacity(n * 2);
        for e in &self.pcm[..n.min(self.pcm.len())] {
            o.extend_from_slice(&e.to_le_bytes());
        }
        Ok(o)
    }
}

impl Drop for Aac {
    fn drop(&mut self) {
        unsafe { fdk::aacDecoder_Close(self.h) }
    }
}

struct Etat {
    abonnes: Vec<mpsc::Sender<Bytes>>,
    dernier_auditeur: Option<Instant>,
    tourne: bool,
}

pub struct Son {
    provider: Arc<dyn IdeviceProvider>,
    /// identifiant partagé avec la session vidéo (Xcode les appaire)
    pub session: uuid::Uuid,
    permanent: std::sync::atomic::AtomicBool,
    etat: Mutex<Etat>,
    ouvert: watch::Sender<bool>,
    journal: Box<dyn Fn(String) + Send + Sync>,
}

impl Son {
    pub fn nouveau(provider: Arc<dyn IdeviceProvider>, permanent: bool, journal: impl Fn(String) + Send + Sync + 'static) -> Arc<Son> {
        let s = Arc::new(Son {
            provider,
            session: uuid::Uuid::new_v4(),
            permanent: std::sync::atomic::AtomicBool::new(permanent),
            etat: Mutex::new(Etat { abonnes: Vec::new(), dernier_auditeur: None, tourne: false }),
            ouvert: watch::channel(false).0,
            journal: Box::new(journal),
        });
        s
    }

    /// Mode permanent : ouvre la session audio tout de suite (et la garde).
    pub fn demarrer(self: &Arc<Self>) {
        let mut e = self.etat.lock().unwrap();
        if self.permanent.load(std::sync::atomic::Ordering::Relaxed) && !e.tourne {
            e.tourne = true;
            tokio::spawn(self.clone().boucle());
        }
    }

    /// Bascule de mode vidéo : permanent en CoreDevice (la vidéo s'appaire au son), à la demande sinon.
    pub fn rendre_permanent(&self, oui: bool) {
        self.permanent.store(oui, std::sync::atomic::Ordering::Relaxed);
    }

    /// Attend l'ouverture de la session audio (au plus `delai`) : la vidéo CoreDevice part après elle.
    pub async fn attendre_ouverture(&self, delai: Duration) -> bool {
        let mut r = self.ouvert.subscribe();
        tokio::time::timeout(delai, r.wait_for(|o| *o)).await.is_ok_and(|r| r.is_ok())
    }

    /// Un auditeur : des messages [longueur][PCM] ; une page en retard perd du son plutôt que d'en accumuler.
    pub fn abonner(self: &Arc<Self>) -> mpsc::Receiver<Bytes> {
        let (tx, rx) = mpsc::channel(50);
        let mut e = self.etat.lock().unwrap();
        e.abonnes.push(tx);
        if !e.tourne {
            e.tourne = true;
            tokio::spawn(self.clone().boucle());
        }
        rx
    }

    fn ecoutee(&self) -> bool {
        let mut e = self.etat.lock().unwrap();
        let avant = e.abonnes.len();
        e.abonnes.retain(|a| !a.is_closed());
        if e.abonnes.len() < avant {
            e.dernier_auditeur = Some(Instant::now());
        }
        self.permanent.load(std::sync::atomic::Ordering::Relaxed) || !e.abonnes.is_empty() || e.dernier_auditeur.is_some_and(|t| t.elapsed() < APRES_DERNIER)
    }

    fn pousser(&self, pcm: &[u8]) -> bool {
        let e = self.etat.lock().unwrap();
        if e.abonnes.is_empty() {
            return false;
        }
        let mut m = Vec::with_capacity(pcm.len() + 4);
        m.extend_from_slice(&(pcm.len() as u32).to_be_bytes());
        m.extend_from_slice(pcm);
        let m = Bytes::from(m);
        for a in &e.abonnes {
            let _ = a.try_send(m.clone());
        }
        true
    }

    fn a_des_auditeurs(&self) -> bool {
        !self.etat.lock().unwrap().abonnes.is_empty()
    }

    async fn boucle(self: Arc<Self>) {
        let mut echecs = 0u32;
        loop {
            if !self.ecoutee() {
                // un auditeur arrivé entre-temps relance la boucle de lui-même seulement si `tourne` est faux
                let fini = {
                    let mut e = self.etat.lock().unwrap();
                    let fini = e.abonnes.iter().all(|a| a.is_closed());
                    if fini {
                        e.tourne = false;
                    }
                    fini
                };
                if fini {
                    // hors mode coredevice, le son est la seule session média : arrêtée pour de bon (pastille de
                    // recopie éteinte)
                    let _ = self.ouvert.send(false);
                    coredevice::arreter_tout(&*self.provider).await;
                    return;
                }
            }
            match self.session().await {
                Ok(()) => echecs = 0,
                Err(e) => {
                    echecs += 1;
                    if echecs <= 3 || echecs.is_multiple_of(20) {
                        (self.journal)(format!("son : {e:#}"));
                    }
                    let _ = self.ouvert.send(false);
                    // pas de sessions à la chaîne : le service d'affichage de l'iPhone se bloquerait
                    tokio::time::sleep(Duration::from_secs(if echecs < 3 { 2 } else { 15 })).await;
                }
            }
        }
    }

    async fn session(&self) -> Result<()> {
        let mut t = tokio::time::timeout(Duration::from_secs(30), doigt::tunnel(&*self.provider)).await.map_err(|_| anyhow!("tunnel : pas de réponse"))??;
        let m = coredevice::ouvrir(&mut t, Genre::Son, self.session).await?;
        let _ = self.ouvert.send(true);
        let mut aac = Aac::nouveau(&ASC_ELD_480)?;
        let mut erreurs = 0u32;
        let mut plus_haut = 0u32;
        let mut dernier = Instant::now();
        let mut tic = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                dg = m.udp.recv() => {
                    let dg = dg.map_err(|e| anyhow!("tunnel du son : {e}"))?;
                    dernier = Instant::now();
                    let Some((seq, _, charge)) = rtp::rtp(&dg.data) else { continue };
                    plus_haut = rtp::etendre(plus_haut, seq);
                    if charge.is_empty() || !self.a_des_auditeurs() {
                        continue;
                    }
                    match aac.decoder(charge) {
                        Ok(pcm) => {
                            erreurs = 0;
                            if !pcm.is_empty() {
                                self.pousser(&pcm);
                            }
                        }
                        Err(e) => {
                            // un changement de volume peut laisser le décodeur dans un état d'erreur : refait
                            erreurs += 1;
                            if erreurs >= 5 {
                                (self.journal)(format!("son : {e:#} : décodeur refait"));
                                aac = Aac::nouveau(&ASC_ELD_480)?;
                                erreurs = 0;
                            }
                        }
                    }
                }
                _ = tic.tick() => {
                    // le rapport part dès le début : écran silencieux, l'iPhone n'envoie rien et couperait sinon
                    m.envoyer(rtp::rapport(m.nous, m.iphone, plus_haut)).await;
                    if !self.ecoutee() {
                        return Ok(());
                    }
                    if dernier.elapsed() > SILENCE {
                        bail!("rien reçu depuis {} s", dernier.elapsed().as_secs());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    /// Encode un son en AAC-ELD 48 kHz stéréo à trames de 480 (comme l'iPhone), avec libfdk-aac, puis le décode.
    fn encoder_eld(pcm: &[i16]) -> (Vec<u8>, Vec<Vec<u8>>) {
        unsafe {
            let mut h: fdk::HANDLE_AACENCODER = ptr::null_mut();
            assert_eq!(fdk::aacEncOpen(&mut h, 0, 2), fdk::AACENC_ERROR_AACENC_OK);
            for (p, v) in [
                (fdk::AACENC_PARAM_AACENC_AOT, fdk::AUDIO_OBJECT_TYPE_AOT_ER_AAC_ELD as u32),
                (fdk::AACENC_PARAM_AACENC_SAMPLERATE, 48000),
                (fdk::AACENC_PARAM_AACENC_CHANNELMODE, fdk::CHANNEL_MODE_MODE_2 as u32),
                (fdk::AACENC_PARAM_AACENC_GRANULE_LENGTH, 480),
                (fdk::AACENC_PARAM_AACENC_BITRATE, 128000),
                (fdk::AACENC_PARAM_AACENC_TRANSMUX, 0),
            ] {
                assert_eq!(fdk::aacEncoder_SetParam(h, p, v), fdk::AACENC_ERROR_AACENC_OK, "paramètre {p}");
            }
            assert_eq!(fdk::aacEncEncode(h, ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()), fdk::AACENC_ERROR_AACENC_OK);
            let mut info: fdk::AACENC_InfoStruct = std::mem::zeroed();
            assert_eq!(fdk::aacEncInfo(h, &mut info), fdk::AACENC_ERROR_AACENC_OK);
            let asc = info.confBuf[..info.confSize as usize].to_vec();
            let mut trames = Vec::new();
            for bloc in pcm.chunks(960) {
                let mut entree = bloc.to_vec();
                let mut sortie = vec![0u8; 4096];
                let (mut pe, mut ps) = (entree.as_mut_ptr() as *mut std::ffi::c_void, sortie.as_mut_ptr() as *mut std::ffi::c_void);
                let (mut ie, mut is) = (fdk::AACENC_BufferIdentifier_IN_AUDIO_DATA as fdk::INT, fdk::AACENC_BufferIdentifier_OUT_BITSTREAM_DATA as fdk::INT);
                let (mut te, mut ts) = ((entree.len() * 2) as fdk::INT, sortie.len() as fdk::INT);
                let (mut ee, mut es) = (2 as fdk::INT, 1 as fdk::INT);
                let de = fdk::AACENC_BufDesc { numBufs: 1, bufs: &mut pe, bufferIdentifiers: &mut ie, bufSizes: &mut te, bufElSizes: &mut ee };
                let ds = fdk::AACENC_BufDesc { numBufs: 1, bufs: &mut ps, bufferIdentifiers: &mut is, bufSizes: &mut ts, bufElSizes: &mut es };
                let args = fdk::AACENC_InArgs { numInSamples: entree.len() as fdk::INT, numAncBytes: 0 };
                let mut out: fdk::AACENC_OutArgs = std::mem::zeroed();
                assert_eq!(fdk::aacEncEncode(h, &de, &ds, &args, &mut out), fdk::AACENC_ERROR_AACENC_OK);
                if out.numOutBytes > 0 {
                    trames.push(sortie[..out.numOutBytes as usize].to_vec());
                }
            }
            fdk::aacEncClose(&mut h);
            (asc, trames)
        }
    }

    #[test]
    fn aac_eld_480_decode() {
        // 1 s de la4 (440 Hz) en stéréo
        let pcm: Vec<i16> = (0..48000).flat_map(|i| {
            let v = ((i as f64 * 440.0 * std::f64::consts::TAU / 48000.0).sin() * 8000.0) as i16;
            [v, v]
        }).collect();
        let (asc, trames) = encoder_eld(&pcm);
        // la configuration de l'encodeur : ELD (type 39), 48 kHz, stéréo, trames de 480 — celle de l'iPhone
        assert_eq!(&asc[..3], &ASC_ELD_480[..3], "ASC de l'encodeur : {asc:02x?}");
        assert!(trames.len() > 90);
        let mut d = Aac::nouveau(&ASC_ELD_480).unwrap();
        let mut total = 0;
        let mut energie = 0f64;
        for t in &trames {
            let o = d.decoder(t).unwrap();
            assert!(o.is_empty() || o.len() == 1920, "trame de {} octets", o.len());
            total += o.len();
            energie += o.chunks(2).map(|c| (i16::from_le_bytes([c[0], c[1]]) as f64).powi(2)).sum::<f64>();
        }
        assert!(total >= 90 * 1920);
        let efficace = (energie / (total / 2) as f64).sqrt();
        assert!(efficace > 2000.0, "son décodé trop faible ({efficace})");
    }

    #[test]
    fn trame_abimee_refusee_sans_planter() {
        let mut d = Aac::nouveau(&ASC_ELD_480).unwrap();
        for _ in 0..3 {
            let _ = d.decoder(&[0xff; 7]);
        }
    }
}
