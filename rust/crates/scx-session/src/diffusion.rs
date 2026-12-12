//! La vidéo diffusée aux pages : messages [longueur 4 octets = 1 + n][type][n octets]
//! (16 = réglages JSON, 0 = image clef, 1 = delta, 2 = image clef + décodeur neuf, 20 = message à afficher).
//! Même format que la session Python : la page (session.html) est la même.

use bytes::Bytes;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::{Notify, mpsc};

pub fn message(type_: u8, corps: &[u8]) -> Bytes {
    let mut m = Vec::with_capacity(corps.len() + 5);
    m.extend_from_slice(&((corps.len() + 1) as u32).to_be_bytes());
    m.push(type_);
    m.extend_from_slice(corps);
    Bytes::from(m)
}

/// Ce que la source vidéo doit faire pour les pages (elle seule tient la connexion à WDA).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Demande {
    /// une image clef, tout de suite
    Clef,
    /// un toucher vient de partir : capturer sans attendre (WDA capture au ralenti un écran immobile)
    Reveil,
    /// passer en vignette (true) ou en pleine qualité (false)
    Vignette(bool),
    /// bouton « Relancer » : refaire la session vidéo de l'iPhone (CoreDevice)
    Relancer,
}

/// Une page qui reçoit la vidéo ; repart d'une image clef si elle prend du retard.
pub struct Abonne {
    file: Mutex<File>,
    signal: Notify,
    /// carte de la flotte : l'image, sans compter comme « quelqu'un regarde »
    pub apercu: bool,
}

struct File {
    messages: VecDeque<(u8, Bytes)>,
    attend_clef: bool,
    ferme: bool,
    /// images de la série rejouée encore en file : elles ne comptent pas comme du retard
    marge: usize,
}

impl Abonne {
    fn pousser(&self, diffuseur: &Diffuseur, type_: u8, msg: Bytes) {
        let mut f = self.file.lock().unwrap();
        match type_ {
            16 | 17 | 20 => f.messages.push_back((type_, msg)),
            0 | 2 => {
                f.attend_clef = false;
                f.messages.push_back((type_, msg));
            }
            _ if !f.attend_clef => {
                // Spectateur en retard (page ou réseau plus lents que le flux) : au-delà de ~2 s d'images en
                // attente, on jette et on repart de la prochaine image clef. Avant : 300 (~13 s) ; les images
                // s'empilaient, la vidéo arrivait en retard et défilait au ralenti (au rythme de la page).
                if f.messages.len() > 45 + f.marge {
                    crate::session::journal(&format!(
                        "spectateur{} en retard (~2 s d'images en attente) : file vidée, reprise à la prochaine image clef",
                        if self.apercu { " (carte)" } else { "" }
                    ));
                    f.messages.retain(|(t, _)| *t == 16 || *t == 17);
                    f.attend_clef = true;
                    diffuseur.demander(Demande::Clef);
                } else {
                    f.messages.push_back((type_, msg));
                }
            }
            _ => {}
        }
        drop(f);
        self.signal.notify_one();
    }

    /// Le message suivant ; None une fois fermé.
    pub async fn suivant(&self) -> Option<Bytes> {
        loop {
            {
                let mut f = self.file.lock().unwrap();
                if let Some((_, m)) = f.messages.pop_front() {
                    f.marge = f.marge.saturating_sub(1);
                    return Some(m);
                }
                if f.ferme {
                    return None;
                }
            }
            self.signal.notified().await;
        }
    }
}

/// Images gardées depuis la dernière image clef (~5 s de mouvement), rejouées à qui arrive
const SERIE_MAX: usize = 150;

pub struct Diffuseur {
    etat: Mutex<Etat>,
    /// remplacé quand la source vidéo change (bascule de mode à chaud) : l'ancienne source voit son canal fermé
    demandes: Mutex<mpsc::UnboundedSender<Demande>>,
    /// ajouté à chaque configuration (type 16) : le mode vidéo et le rognage, pour que la page suive une bascule
    en_plus: Mutex<serde_json::Map<String, serde_json::Value>>,
}

struct Etat {
    config: Option<Bytes>,
    /// la dernière image clef et les deltas qui suivent, redonnés au nouvel arrivant (écran figé : WDA n'envoie
    /// plus rien, la page restait noire)
    gop: Vec<(u8, Bytes)>,
    abonnes: Vec<Arc<Abonne>>,
    derniere_image: Option<Instant>,
    images: u64,
}

impl Diffuseur {
    pub fn nouveau() -> (Arc<Diffuseur>, mpsc::UnboundedReceiver<Demande>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let d = Diffuseur {
            etat: Mutex::new(Etat { config: None, gop: Vec::new(), abonnes: Vec::new(), derniere_image: None, images: 0 }),
            demandes: Mutex::new(tx),
            en_plus: Mutex::new(serde_json::Map::new()),
        };
        (Arc::new(d), rx)
    }

    pub fn demander(&self, d: Demande) {
        let _ = self.demandes.lock().unwrap().send(d);
    }

    /// Nouveau canal de demandes pour une nouvelle source vidéo ; l'ancien se ferme (sa source s'arrête).
    pub fn nouvelles_demandes(&self) -> mpsc::UnboundedReceiver<Demande> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.demandes.lock().unwrap() = tx;
        rx
    }

    /// Champs ajoutés aux configurations publiées (mode vidéo, rognage).
    pub fn regler_en_plus(&self, champs: serde_json::Map<String, serde_json::Value>) {
        *self.en_plus.lock().unwrap() = champs;
    }

    pub fn publier(&self, type_: u8, corps: &[u8]) {
        let complete;
        let corps = match type_ {
            16 => {
                let en_plus = self.en_plus.lock().unwrap().clone();
                match serde_json::from_slice::<serde_json::Value>(corps) {
                    Ok(serde_json::Value::Object(mut c)) if !en_plus.is_empty() => {
                        c.extend(en_plus);
                        complete = serde_json::Value::Object(c).to_string().into_bytes();
                        &complete[..]
                    }
                    _ => corps,
                }
            }
            _ => corps,
        };
        let msg = message(type_, corps);
        let abonnes = {
            let mut e = self.etat.lock().unwrap();
            match type_ {
                16 => {
                    e.config = Some(msg.clone());
                    e.gop.clear();
                }
                3 | 17 | 20 => {}
                _ => {
                    e.images += 1;
                    e.derniere_image = Some(Instant::now());
                    if type_ == 0 || type_ == 2 {
                        e.gop = vec![(type_, msg.clone())];
                    } else if !e.gop.is_empty() {
                        e.gop.push((type_, msg.clone()));
                        if e.gop.len() > SERIE_MAX {
                            // Trop long à rejouer. Une image clef demandée se voit (l'iPhone la plafonne à ~60 Ko :
                            // floue sur un grand écran, puis nette peu à peu) : seulement si personne ne regarde, pour
                            // que le prochain venu ait une série neuve et déjà nette. Sinon, il la demandera.
                            e.gop.clear();
                            if e.abonnes.is_empty() {
                                self.demander(Demande::Clef);
                            }
                        }
                    }
                }
            }
            e.abonnes.clone()
        };
        for a in abonnes {
            a.pousser(self, type_, msg.clone());
        }
    }

    /// Un message à afficher sur la page (« WDA relancé »…)
    pub fn annoncer(&self, texte: &str, duree: u32) {
        self.publier(20, serde_json::json!({"texte": texte, "duree": duree}).to_string().as_bytes());
    }

    pub fn abonner(&self, apercu: bool) -> Arc<Abonne> {
        let a = Arc::new(Abonne {
            file: Mutex::new(File { messages: VecDeque::new(), attend_clef: true, ferme: false, marge: 0 }),
            signal: Notify::new(),
            apercu,
        });
        {
            let mut e = self.etat.lock().unwrap();
            if let Some(c) = &e.config {
                a.pousser(self, 16, c.clone());
            }
            // La série depuis la dernière image clef, entière : la page la décode d'un trait (dessiner ne coûte
            // plus rien) et montre tout de suite l'image exacte, nette. Demander une image clef à chaque venue
            // (essayé) montrait l'ancienne image, puis une image floue qui se précisait peu à peu sur les grands
            // écrans (iPhone 12 : 1136×2464 dans ~60 Ko). Pas de série : là seulement, on en demande une.
            let serie = !e.gop.is_empty();
            if serie {
                let mut f = a.file.lock().unwrap();
                f.messages.extend(e.gop.iter().cloned());
                f.marge = f.messages.len();
                f.attend_clef = false;
            }
            e.abonnes.push(a.clone());
            drop(e);
            if !serie {
                self.demander(Demande::Clef);
            }
            a.signal.notify_one();
        }
        a
    }

    pub fn desabonner(&self, a: &Arc<Abonne>) {
        a.file.lock().unwrap().ferme = true;
        a.signal.notify_one();
        self.etat.lock().unwrap().abonnes.retain(|x| !Arc::ptr_eq(x, a));
    }

    /// Quelqu'un regarde (ou la toute première image n'est pas encore arrivée).
    pub fn regarde(&self) -> bool {
        let e = self.etat.lock().unwrap();
        !e.abonnes.is_empty() || e.images == 0
    }

    pub fn oublier_images(&self) {
        self.etat.lock().unwrap().gop.clear();
    }

    pub fn age_image(&self) -> Option<f64> {
        self.etat.lock().unwrap().derniere_image.map(|t| (t.elapsed().as_secs_f64() * 10.0).round() / 10.0)
    }

    pub fn premiere_recue(&self) -> bool {
        self.etat.lock().unwrap().images > 0
    }

    /// (regardée par une page en grand, nombre d'aperçus)
    pub fn spectateurs(&self) -> (bool, usize, usize) {
        let e = self.etat.lock().unwrap();
        let apercus = e.abonnes.iter().filter(|a| a.apercu).count();
        (e.abonnes.len() > apercus, apercus, e.abonnes.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bascule_de_source_ferme_l_ancien_canal_et_annonce_le_mode() {
        let (d, mut ancien) = Diffuseur::nouveau();
        let mut nouveau = d.nouvelles_demandes();
        assert!(ancien.recv().await.is_none(), "l'ancienne source voit son canal fermé : elle s'arrête");
        d.demander(Demande::Clef);
        assert_eq!(nouveau.try_recv().ok(), Some(Demande::Clef));
        let mut m = serde_json::Map::new();
        m.insert("mode".into(), serde_json::json!("coredevice"));
        d.regler_en_plus(m);
        d.publier(16, br#"{"codec":"hvc1"}"#);
        let a = d.abonner(false);
        let c: serde_json::Value = serde_json::from_slice(&a.suivant().await.unwrap()[5..]).unwrap();
        assert_eq!((c["codec"].as_str(), c["mode"].as_str()), (Some("hvc1"), Some("coredevice")));
    }

    #[tokio::test]
    async fn nouvel_abonne_recoit_reglages_puis_gop() {
        let (d, mut demandes) = Diffuseur::nouveau();
        d.publier(16, b"{\"codec\":\"avc1\"}");
        d.publier(0, b"clef");
        d.publier(1, b"delta");
        let a = d.abonner(false);
        assert_eq!(&a.suivant().await.unwrap()[5..], b"{\"codec\":\"avc1\"}");
        assert_eq!(&a.suivant().await.unwrap()[4..], b"\x00clef");
        assert_eq!(&a.suivant().await.unwrap()[4..], b"\x01delta");
        assert_eq!(demandes.try_recv().ok(), None, "série en mémoire : pas d'image clef demandée (floue)");
        // série longue : rejouée entière, au-delà de la limite de retard d'un spectateur
        d.desabonner(&a);
        for _ in 0..100 {
            d.publier(1, b"delta");
        }
        let b = d.abonner(false);
        let mut n = 0;
        while let Ok(Some(_)) = tokio::time::timeout(std::time::Duration::from_millis(20), b.suivant()).await {
            n += 1;
        }
        assert_eq!(n, 1 + 1 + 101);
        // en direct pendant que la série part : pas pris pour du retard
        d.desabonner(&b);
        let c = d.abonner(false);
        for _ in 0..40 {
            d.publier(1, b"delta");
        }
        let mut n = 0;
        while let Ok(Some(_)) = tokio::time::timeout(std::time::Duration::from_millis(20), c.suivant()).await {
            n += 1;
        }
        assert_eq!(n, 1 + 1 + 101 + 40);
        assert_eq!(demandes.try_recv().ok(), None);
        // pas de série : une image clef est demandée
        let (d2, mut demandes2) = Diffuseur::nouveau();
        let _c = d2.abonner(false);
        assert_eq!(demandes2.try_recv().ok(), Some(Demande::Clef));
    }

    #[tokio::test]
    async fn delta_sans_clef_ignore() {
        let (d, _r) = Diffuseur::nouveau();
        let a = d.abonner(true);
        d.publier(1, b"delta orphelin");
        d.publier(0, b"clef");
        assert_eq!(&a.suivant().await.unwrap()[4..], b"\x00clef");
        assert_eq!(d.spectateurs(), (false, 1, 1));
        d.desabonner(&a);
        assert!(a.suivant().await.is_none());
    }
}
