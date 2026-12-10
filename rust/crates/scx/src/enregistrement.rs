//! `scx enregistrer` : la vidéo d'une session en cours, lue sur son /flux, écrite en MP4 par ffmpeg (copie du
//! flux H.264/HEVC, sans réencodage ; JPEG/PNG réencodés en H.264), comme `-r` de la V1 (classe Enregistreur).
//!
//! Le flux : messages [longueur 4 octets = 1 + n][type][n octets] ; 16 = réglages JSON ({"codec", "description"}),
//! 0 = image clef, 1 = delta, 2 = image clef + décodeur neuf ; 3, 17, 20 : son, état, message (pas dans le MP4).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::distant::Session;

const DEBUT_ANNEXB: &[u8] = &[0, 0, 0, 1];

/// Les SPS/PPS d'un enregistrement avcC, en Annex B (pour ffmpeg).
pub fn avcc_en_annexb(description: &[u8]) -> Result<Vec<u8>> {
    let d = description;
    let court = || anyhow!("avcC tronqué");
    let mut sortie = Vec::new();
    let mut i = 6;
    let n_sps = (*d.get(5).ok_or_else(court)? & 0x1f) as usize;
    for _ in 0..n_sps {
        i = copier_nal(d, i, &mut sortie).ok_or_else(court)?;
    }
    let n_pps = *d.get(i).ok_or_else(court)? as usize;
    i += 1;
    for _ in 0..n_pps {
        i = copier_nal(d, i, &mut sortie).ok_or_else(court)?;
    }
    Ok(sortie)
}

/// Les VPS/SPS/PPS d'un enregistrement hvcC, en Annex B (pour ffmpeg).
pub fn hvcc_en_annexb(description: &[u8]) -> Result<Vec<u8>> {
    let d = description;
    let court = || anyhow!("hvcC tronqué");
    let mut sortie = Vec::new();
    let tableaux = *d.get(22).ok_or_else(court)? as usize;
    let mut i = 23;
    for _ in 0..tableaux {
        let n = u16::from_be_bytes([*d.get(i + 1).ok_or_else(court)?, *d.get(i + 2).ok_or_else(court)?]) as usize;
        i += 3;
        for _ in 0..n {
            i = copier_nal(d, i, &mut sortie).ok_or_else(court)?;
        }
    }
    Ok(sortie)
}

/// Une unité [longueur 2 octets][données] à `i` → 00 00 00 01 + données ; rend la position suivante.
fn copier_nal(d: &[u8], i: usize, sortie: &mut Vec<u8>) -> Option<usize> {
    let n = u16::from_be_bytes([*d.get(i)?, *d.get(i + 1)?]) as usize;
    let donnees = d.get(i + 2..i + 2 + n)?;
    sortie.extend_from_slice(DEBUT_ANNEXB);
    sortie.extend_from_slice(donnees);
    Some(i + 2 + n)
}

/// Des unités précédées de leur longueur sur 4 octets (format MP4) → Annex B.
pub fn longueurs_en_annexb(donnees: &[u8]) -> Vec<u8> {
    let mut sortie = Vec::with_capacity(donnees.len() + 16);
    let mut i = 0;
    while i + 4 <= donnees.len() {
        let n = u32::from_be_bytes([donnees[i], donnees[i + 1], donnees[i + 2], donnees[i + 3]]) as usize;
        let fin = (i + 4 + n).min(donnees.len());
        sortie.extend_from_slice(DEBUT_ANNEXB);
        sortie.extend_from_slice(&donnees[i + 4..fin]);
        i += 4 + n;
    }
    sortie
}

/// Découpe le flux d'octets en messages (type, corps), quel que soit le découpage des morceaux HTTP.
#[derive(Default)]
pub struct Lecteur {
    tampon: Vec<u8>,
}

impl Lecteur {
    pub fn pousser(&mut self, octets: &[u8]) {
        self.tampon.extend_from_slice(octets);
    }

    pub fn suivant(&mut self) -> Option<(u8, Vec<u8>)> {
        loop {
            if self.tampon.len() < 4 {
                return None;
            }
            let n = u32::from_be_bytes([self.tampon[0], self.tampon[1], self.tampon[2], self.tampon[3]]) as usize;
            if n == 0 {
                self.tampon.drain(..4); // message vide : rien à lire
                continue;
            }
            if self.tampon.len() < 4 + n {
                return None;
            }
            let type_ = self.tampon[4];
            let corps = self.tampon[5..4 + n].to_vec();
            self.tampon.drain(..4 + n);
            return Some((type_, corps));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Codec {
    H264,
    Hevc,
    Jpeg,
    Png,
}

/// Le codec et les paramètres (Annex B) d'un message de réglages.
pub fn lire_reglages(json: &[u8]) -> Result<(Codec, Vec<u8>)> {
    let v: Value = serde_json::from_slice(json).context("réglages vidéo illisibles")?;
    let nom = v["codec"].as_str().unwrap_or("");
    let codec = match nom {
        "jpeg" => Codec::Jpeg,
        "png" => Codec::Png,
        _ if nom.starts_with("hvc") || nom.starts_with("hev") => Codec::Hevc,
        _ if nom.starts_with("avc") || nom.is_empty() => Codec::H264,
        _ => bail!("codec inconnu : {nom}"),
    };
    let parametres = match v["description"].as_str().filter(|d| !d.is_empty()) {
        None => Vec::new(),
        Some(d) => {
            let octets = base64::engine::general_purpose::STANDARD.decode(d).context("description en base64 illisible")?;
            match codec {
                Codec::Hevc => hvcc_en_annexb(&octets)?,
                Codec::H264 => avcc_en_annexb(&octets)?,
                _ => Vec::new(),
            }
        }
    };
    Ok((codec, parametres))
}

/// Ce qu'on donne à ffmpeg pour une image : avec une description (avcC/hvcC), les images arrivent en longueurs
/// sur 4 octets et on remet les paramètres devant chaque image clef ; sinon elles sont déjà en Annex B.
pub fn image_pour_ffmpeg(type_: u8, corps: &[u8], parametres: &[u8]) -> Vec<u8> {
    if parametres.is_empty() {
        return corps.to_vec();
    }
    let mut sortie = if type_ == 0 || type_ == 2 { parametres.to_vec() } else { Vec::new() };
    sortie.extend(longueurs_en_annexb(corps));
    sortie
}

/// Les arguments de ffmpeg (mêmes que la V1).
pub fn arguments_ffmpeg(codec: Codec, fichier: &Path) -> Vec<String> {
    let entree: &[&str] = match codec {
        Codec::Jpeg => &["-f", "image2pipe", "-c:v", "mjpeg"],
        Codec::Png => &["-f", "image2pipe", "-c:v", "png"],
        Codec::Hevc => &["-f", "hevc"],
        Codec::H264 => &["-f", "h264"],
    };
    let sortie: &[&str] = match codec {
        Codec::Jpeg | Codec::Png => {
            &["-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2", "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p"]
        }
        _ => &["-c:v", "copy"],
    };
    let mut a: Vec<String> = ["-loglevel", "error", "-y", "-use_wallclock_as_timestamps", "1"].iter().map(|s| s.to_string()).collect();
    a.extend(entree.iter().map(|s| s.to_string()));
    a.extend(["-i", "pipe:0"].iter().map(|s| s.to_string()));
    a.extend(sortie.iter().map(|s| s.to_string()));
    a.extend(["-fps_mode", "passthrough", "-movflags", "+faststart"].iter().map(|s| s.to_string()));
    a.push(fichier.to_string_lossy().into_owned());
    a
}

pub fn ffmpeg_present() -> bool {
    std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

enum Sortie {
    Ffmpeg(tokio::process::Child, tokio::process::ChildStdin),
    Brut(tokio::fs::File),
}

impl Sortie {
    async fn ecrire(&mut self, octets: &[u8]) -> Result<()> {
        match self {
            Sortie::Ffmpeg(_, entree) => entree.write_all(octets).await.context("ffmpeg s'est arrêté"),
            Sortie::Brut(f) => f.write_all(octets).await.context("écriture du fichier"),
        }
    }

    async fn finir(self) -> Result<()> {
        match self {
            Sortie::Ffmpeg(mut enfant, entree) => {
                drop(entree); // fin du flux : ffmpeg termine le MP4
                match tokio::time::timeout(Duration::from_secs(15), enfant.wait()).await {
                    Ok(Ok(s)) if s.success() => Ok(()),
                    Ok(Ok(s)) => bail!("ffmpeg a échoué ({s})"),
                    Ok(Err(e)) => Err(e.into()),
                    Err(_) => {
                        let _ = enfant.kill().await;
                        bail!("ffmpeg ne finit pas : arrêté")
                    }
                }
            }
            Sortie::Brut(mut f) => Ok(f.flush().await?),
        }
    }
}

/// Enregistre jusqu'à Ctrl+C, la fin de `duree`, ou la fin de la session.
pub async fn enregistrer(session: &Session, fichier: PathBuf, duree: Option<u64>, brut: bool) -> Result<()> {
    if !brut && !ffmpeg_present() {
        bail!(
            "ffmpeg introuvable : installe-le (apt install ffmpeg / brew install ffmpeg), \
             ou enregistre le flux H.264 tel quel avec --brut (fichier .h264, lisible par ffplay/VLC)"
        );
    }
    let mut reponse = session.flux().await?;
    let mut lecteur = Lecteur::default();
    let mut sortie: Option<Sortie> = None;
    let mut parametres = Vec::new();
    let mut images = 0u64;
    let debut = Instant::now();
    let fin = duree.map(|s| debut + Duration::from_secs(s));
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    eprintln!("Enregistrement de {session} dans {} (Ctrl+C pour finir)…", fichier.display());
    let raison = 'boucle: loop {
        let reste = fin.map(|f| f.saturating_duration_since(Instant::now())).unwrap_or(Duration::from_secs(3600));
        // la première image doit venir vite
        let attente = if sortie.is_none() { reste.min(Duration::from_secs(15)) } else { reste };
        let morceau = tokio::select! {
            _ = &mut ctrl_c => break 'boucle "arrêté",
            _ = tokio::time::sleep(attente) => {
                if fin.is_some_and(|f| Instant::now() >= f) {
                    break 'boucle "durée atteinte";
                }
                if sortie.is_none() {
                    bail!("pas d'image en 15 s : la session diffuse-t-elle (WDA prêt) ?");
                }
                continue;
            }
            m = session.lire_flux(&mut reponse) => m?,
        };
        let Some(morceau) = morceau else { break 'boucle "fin du flux de la session" };
        lecteur.pousser(morceau.as_ref());
        while let Some((type_, corps)) = lecteur.suivant() {
            match type_ {
                16 => {
                    let (codec, p) = lire_reglages(&corps)?;
                    parametres = p;
                    if sortie.is_none() {
                        sortie = Some(if brut {
                            if matches!(codec, Codec::Jpeg | Codec::Png) {
                                bail!("--brut : la session envoie du {codec:?}, pas un flux vidéo ; enregistre en MP4 avec ffmpeg");
                            }
                            Sortie::Brut(tokio::fs::File::create(&fichier).await.with_context(|| format!("{} : écriture impossible", fichier.display()))?)
                        } else {
                            let mut enfant = tokio::process::Command::new("ffmpeg")
                                .args(arguments_ffmpeg(codec, &fichier))
                                .stdin(std::process::Stdio::piped())
                                .stdout(std::process::Stdio::null())
                                .kill_on_drop(true)
                                .spawn()
                                .context("lancement de ffmpeg")?;
                            let entree = enfant.stdin.take().ok_or_else(|| anyhow!("ffmpeg sans entrée"))?;
                            Sortie::Ffmpeg(enfant, entree)
                        });
                    }
                }
                0..=2 => {
                    // une image avant les réglages : on attend les réglages (ils arrivent en premier)
                    if let Some(s) = sortie.as_mut() {
                        s.ecrire(&image_pour_ffmpeg(type_, &corps, &parametres)).await?;
                        images += 1;
                    }
                }
                _ => {} // son, état, messages : pas dans la vidéo
            }
        }
    };
    let Some(s) = sortie else { bail!("aucune image reçue ({raison})") };
    s.finir().await?;
    let taille = std::fs::metadata(&fichier).map(|m| m.len()).unwrap_or(0);
    println!(
        "Enregistrement : {} ({images} images, {:.1} s, {:.1} Mo ; {raison})",
        fichier.display(),
        debut.elapsed().as_secs_f64(),
        taille as f64 / 1e6
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: &[u8] = &[0x67, 0x64, 0x00, 0x33, 0xac];
    const PPS: &[u8] = &[0x68, 0xee, 0x3c, 0x80];

    fn avcc() -> Vec<u8> {
        let mut d = vec![1, 0x64, 0x00, 0x33, 0xff, 0xe1];
        d.extend((SPS.len() as u16).to_be_bytes());
        d.extend(SPS);
        d.push(1);
        d.extend((PPS.len() as u16).to_be_bytes());
        d.extend(PPS);
        d
    }

    #[test]
    fn avcc_vers_annexb() {
        let mut attendu = vec![0, 0, 0, 1];
        attendu.extend(SPS);
        attendu.extend([0, 0, 0, 1]);
        attendu.extend(PPS);
        assert_eq!(avcc_en_annexb(&avcc()).unwrap(), attendu);
        assert!(avcc_en_annexb(&avcc()[..9]).is_err());
        assert!(avcc_en_annexb(&[]).is_err());
    }

    #[test]
    fn hvcc_vers_annexb() {
        let mut d = vec![0u8; 22];
        d.push(3); // VPS, SPS, PPS
        for (type_, nal) in [(32u8, &[0x40u8, 0x01][..]), (33, &[0x42, 0x01, 0x01]), (34, &[0x44, 0x01])] {
            d.push(0x80 | type_);
            d.extend(1u16.to_be_bytes());
            d.extend((nal.len() as u16).to_be_bytes());
            d.extend(nal);
        }
        assert_eq!(
            hvcc_en_annexb(&d).unwrap(),
            vec![0, 0, 0, 1, 0x40, 0x01, 0, 0, 0, 1, 0x42, 0x01, 0x01, 0, 0, 0, 1, 0x44, 0x01]
        );
        assert!(hvcc_en_annexb(&d[..30]).is_err());
    }

    #[test]
    fn longueurs_vers_annexb() {
        let d = [0, 0, 0, 2, 0x65, 0x88, 0, 0, 0, 1, 0x41];
        assert_eq!(longueurs_en_annexb(&d), vec![0, 0, 0, 1, 0x65, 0x88, 0, 0, 0, 1, 0x41]);
        // une longueur qui dépasse : on garde ce qui est là, sans paniquer
        assert_eq!(longueurs_en_annexb(&[0, 0, 0, 9, 1]), vec![0, 0, 0, 1, 1]);
    }

    #[test]
    fn lecteur_recolle_les_morceaux() {
        let mut flux = Vec::new();
        for (t, c) in [(16u8, &b"{\"codec\":\"avc1.640033\"}"[..]), (0, b"clef"), (1, b"delta")] {
            flux.extend(((c.len() + 1) as u32).to_be_bytes());
            flux.push(t);
            flux.extend(c);
        }
        let mut l = Lecteur::default();
        let mut recus = Vec::new();
        for morceau in flux.chunks(3) {
            l.pousser(morceau);
            while let Some(m) = l.suivant() {
                recus.push(m);
            }
        }
        assert_eq!(recus.len(), 3);
        assert_eq!(recus[1], (0, b"clef".to_vec()));
        assert_eq!(recus[2], (1, b"delta".to_vec()));
    }

    #[test]
    fn reglages_et_images() {
        let (c, p) = lire_reglages(br#"{"codec":"avc1.640033"}"#).unwrap();
        assert_eq!((c, p.len()), (Codec::H264, 0));
        // sans description, l'image passe telle quelle (WDA du fork : déjà en Annex B)
        assert_eq!(image_pour_ffmpeg(0, &[0, 0, 0, 1, 0x65], &p), vec![0, 0, 0, 1, 0x65]);
        let b64 = base64::engine::general_purpose::STANDARD.encode(avcc());
        let (c, p) = lire_reglages(format!(r#"{{"codec":"avc1.640033","description":"{b64}"}}"#).as_bytes()).unwrap();
        assert_eq!(c, Codec::H264);
        assert!(p.starts_with(&[0, 0, 0, 1, 0x67]));
        let clef = image_pour_ffmpeg(0, &[0, 0, 0, 1, 0x65], &p);
        assert!(clef.starts_with(&p) && clef.ends_with(&[0, 0, 0, 1, 0x65]));
        assert_eq!(image_pour_ffmpeg(1, &[0, 0, 0, 1, 0x41], &p), vec![0, 0, 0, 1, 0x41]);
        assert_eq!(lire_reglages(br#"{"codec":"hvc1.1.6.L150"}"#).unwrap().0, Codec::Hevc);
        assert_eq!(lire_reglages(br#"{"codec":"jpeg"}"#).unwrap().0, Codec::Jpeg);
        assert!(lire_reglages(br#"{"codec":"vp9"}"#).is_err());
    }

    #[test]
    fn ffmpeg_en_copie() {
        let a = arguments_ffmpeg(Codec::H264, Path::new("/tmp/x.mp4"));
        let s = a.join(" ");
        assert!(s.contains("-f h264 -i pipe:0 -c:v copy"), "{s}");
        assert!(s.ends_with("+faststart /tmp/x.mp4"));
        assert!(arguments_ffmpeg(Codec::Jpeg, Path::new("x.mp4")).contains(&"libx264".to_owned()));
        assert!(arguments_ffmpeg(Codec::Hevc, Path::new("x.mp4")).join(" ").contains("-f hevc"));
    }
}
