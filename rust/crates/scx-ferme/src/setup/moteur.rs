//! Joue une recette sur un iPhone : lit l'écran, touche ce qui est écrit, vérifie.

use super::ecran::{Ecran, Texte};
use super::recette::{Action, Recette};
use anyhow::{Result, bail};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::time::{Duration, Instant};

/// Ce que le moteur sait faire sur un iPhone (séparé de la ferme, pour l'essayer sans iPhone).
pub trait Appareil: Sync {
    fn lire(&self) -> impl Future<Output = Result<Ecran>> + Send;
    fn toucher(&self, x: f64, y: f64) -> impl Future<Output = Result<()>> + Send;
    fn glisser(&self, de: (f64, f64), a: (f64, f64), ms: u64) -> impl Future<Output = Result<()>> + Send;
    /// Glisser-déposer d'une icône : posé, déplacé lentement, tenu sur la cible, levé
    fn porter(&self, de: (f64, f64), a: (f64, f64)) -> impl Future<Output = Result<()>> + Send;
    fn taper(&self, texte: &str) -> impl Future<Output = Result<()>> + Send;
    /// Le code de l'iPhone, tapé par sa session
    fn code(&self) -> impl Future<Output = Result<()>> + Send;
    fn ouvrir(&self, url: &str, app: Option<&str>) -> impl Future<Output = Result<()>> + Send;
    fn fermer(&self, bundle: &str) -> impl Future<Output = Result<()>> + Send;
    fn accueil(&self) -> impl Future<Output = Result<()>> + Send;
    fn apps(&self) -> impl Future<Output = Result<HashSet<String>>> + Send;
    /// Remet l'iPhone déverrouillé s'il s'est verrouillé
    fn assurer_ouvert(&self) -> impl Future<Output = Result<()>> + Send;
}

/// Ce que le moteur raconte pendant qu'il travaille.
pub enum Dit<'a> {
    Fait(&'a str),
    /// À la personne de faire quelque chose sur l'iPhone
    AToi(&'a str),
    /// Elle l'a fait
    Repris,
}

/// Échec avec l'écran où ça a bloqué.
#[derive(Debug)]
pub struct Blocage {
    pub message: String,
    pub png: Vec<u8>,
}

impl std::fmt::Display for Blocage {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Blocage {}

pub fn blocage<T>(message: impl Into<String>, e: Ecran) -> Result<T> {
    Err(Blocage { message: message.into(), png: e.png }.into())
}

/// Attente de la personne, au plus
const A_TOI_MAX: Duration = Duration::from_secs(600);

/// Le bouton flottant d'AssistiveTouch : collé au bord droit, à sa place d'origine ou sur la rangée vide.
pub const BOUTON_X: f64 = 0.914;
pub const BOUTON_ORIGINE: f64 = 0.748;
pub const BOUTON_RANGE: f64 = 0.477;
/// Son menu est ouvert. Deux libellés : « Appareil » est parfois mal lu sur un fond clair.
const BOUTON_MENU: &str = "Appareil|Device|Gestes|Gestures";
/// Deux essais à sa place d'origine, celle d'iOS 26, collé en haut (barre d'état), puis la rangée du milieu.
const BOUTON_PLACES: [(f64, f64); 5] =
    [(BOUTON_X, BOUTON_ORIGINE), (BOUTON_X, BOUTON_ORIGINE), (BOUTON_X, 0.795), (0.436, 0.048), (BOUTON_X, BOUTON_RANGE)];

pub struct Moteur<'a, A> {
    pub a: &'a A,
    pub variables: HashMap<String, String>,
    pub dire: &'a (dyn Fn(Dit) + Send + Sync),
    /// Multiplie les attentes (0 dans les essais)
    pub rythme: f64,
}

/// Le plus haut ou le plus bas des libellés trouvés
fn choisir(vus: &[Texte], premier: bool) -> Option<Texte> {
    if premier { vus.first() } else { vus.last() }.cloned()
}

impl<A: Appareil> Moteur<'_, A> {
    pub async fn attendre(&self, s: f64) {
        tokio::time::sleep(Duration::from_secs_f64(s * self.rythme)).await;
    }

    fn fait(&self, texte: &str) {
        (self.dire)(Dit::Fait(texte));
    }

    fn remplir(&self, s: &str) -> Result<String> {
        let mut r = s.to_owned();
        for (k, v) in &self.variables {
            r = r.replace(&format!("{{{k}}}"), v);
        }
        if let Some((_, trou)) = r.split_once('{') {
            bail!("il manque « {} » dans les choix du setup", trou.split('}').next().unwrap_or(trou));
        }
        Ok(r)
    }

    fn remplis(&self, l: &[String]) -> Result<Vec<String>> {
        l.iter().map(|s| self.remplir(s)).collect()
    }

    fn montre_tout(&self, e: &Ecran, motifs: &[String]) -> Result<bool> {
        Ok(self.remplis(motifs)?.iter().all(|m| e.montre(m)))
    }

    fn montre_un(&self, e: &Ecran, motifs: &[String]) -> Result<bool> {
        Ok(self.remplis(motifs)?.iter().any(|m| e.montre(m)))
    }

    pub async fn jouer(&self, r: &Recette) -> Result<()> {
        self.a.assurer_ouvert().await?;
        self.tout(&r.etapes).await?;
        if r.fini.is_some() || r.fini_app.is_some() || r.fini_vide {
            self.suivre(r).await?;
        }
        self.tout(&r.apres).await
    }

    async fn tout(&self, l: &[Action]) -> Result<()> {
        for a in l {
            self.faire(a).await?;
        }
        Ok(())
    }

    async fn suivre(&self, r: &Recette) -> Result<()> {
        let app = r.fini_app.as_deref().map(|a| self.remplir(a)).transpose()?;
        let mut servies = vec![0u32; r.regles.len()];
        let mut depuis = Instant::now();
        let (mut tours, mut vides) = (0, 0);
        loop {
            tours += 1;
            if let Some(app) = &app
                && self.a.apps().await?.contains(app)
            {
                return Ok(());
            }
            let e = self.a.lire().await?;
            if let Some(f) = &r.fini
                && self.montre_tout(&e, f)?
                && !self.montre_un(&e, &r.fini_sauf)?
            {
                return Ok(());
            }
            if r.fini_vide {
                vides = if e.textes.iter().any(|t| t.y > 0.045) { 0 } else { vides + 1 };
                match vides {
                    0 => {}
                    1 => {
                        self.attendre(1.5).await;
                        continue;
                    }
                    _ => return Ok(()),
                }
            }
            if let Some(m) = r.echec.iter().find(|m| e.montre(m)) {
                let lu = e.textes.iter().find(|t| m.split('|').any(|m| super::ecran::correspond(&t.texte, m))).map_or(m.clone(), |t| t.texte.clone());
                return blocage(format!("l'iPhone affiche « {lu} »"), e);
            }
            let mut choisie = None;
            for (i, g) in r.regles.iter().enumerate() {
                if servies[i] < g.max && self.montre_tout(&e, &g.quand)? && !self.montre_un(&e, &g.sauf)? {
                    choisie = Some(i);
                    break;
                }
            }
            if let Some(i) = choisie {
                servies[i] += 1;
                self.tout(&r.regles[i].faire).await?;
                depuis = Instant::now();
            } else if depuis.elapsed().as_secs_f64() > r.patience || (self.rythme == 0.0 && tours > 50) {
                return blocage(format!("écran pas reconnu (lu : {})", e.resume()), e);
            }
            self.attendre(1.2).await;
        }
    }

    async fn faire(&self, a: &Action) -> Result<()> {
        match a {
            Action::Url(u, app) => {
                self.a.ouvrir(&self.remplir(u)?, app.as_deref()).await?;
                self.attendre(2.5).await;
            }
            Action::Fermer(b) => {
                self.a.fermer(b).await?;
                self.attendre(1.0).await;
            }
            Action::Accueil => {
                self.a.accueil().await?;
                self.attendre(1.0).await;
            }
            Action::MenuAssistance => {
                self.a.accueil().await?;
                self.attendre(1.5).await;
                if self.ouvrir_menu().await?.is_none() {
                    return blocage("bouton AssistiveTouch introuvable", self.a.lire().await?);
                }
            }
            Action::Toucher { libelles, zone, premier, defiler, x } => {
                let t = self.chercher(&self.remplis(libelles)?, *zone, *premier, *defiler).await?;
                self.fait(&format!("touche « {} »", t.texte));
                self.a.toucher(x.unwrap_or(t.x), t.y).await?;
                self.attendre(1.5).await;
            }
            Action::Point(x, y) => {
                self.a.toucher(*x, *y).await?;
                self.attendre(0.5).await;
            }
            Action::Appui(x, y) => {
                self.a.glisser((*x, *y), (*x, *y), 1200).await?;
                self.attendre(0.5).await;
            }
            Action::Glisser([x1, y1, x2, y2]) => {
                self.a.glisser((*x1, *y1), (*x2, *y2), 500).await?;
                self.attendre(1.0).await;
            }
            Action::Interrupteur { libelles, allume, premier } => self.regler(&self.remplis(libelles)?, *allume, *premier).await?,
            Action::TailleTexte(n) => self.regler_texte(*n).await?,
            Action::Taper(t) => {
                self.a.taper(&self.remplir(t)?).await?;
                self.attendre(0.5).await;
            }
            Action::Code => {
                self.fait("tape le code de l'iPhone");
                self.a.code().await?;
                self.attendre(0.5).await;
            }
            Action::Verifier(t, sinon) => {
                let e = self.a.lire().await?;
                if !e.montre(&self.remplir(t)?) {
                    return blocage(self.remplir(sinon)?, e);
                }
            }
            Action::AttendreTexte(m) => {
                let m = self.remplir(m)?;
                let mut e = self.a.lire().await?;
                for _ in 0..12 {
                    if e.montre(&m) {
                        return Ok(());
                    }
                    self.attendre(1.0).await;
                    e = self.a.lire().await?;
                }
                if !e.montre(&m) {
                    return blocage(format!("« {} » n'apparaît pas", m.trim_start_matches('~')), e);
                }
            }
            Action::Attendre(ms) => self.attendre(*ms as f64 / 1000.0).await,
            Action::AToi(m, tant_que) => self.a_toi(&self.remplir(m)?, tant_que).await?,
        }
        Ok(())
    }

    /// Regarde sans rien toucher, jusqu'à ce que la personne ait fini (deux lectures de suite sans ce texte).
    async fn a_toi(&self, m: &str, tant_que: &str) -> Result<()> {
        (self.dire)(Dit::AToi(m));
        let debut = Instant::now();
        let mut partis = 0;
        while partis < 2 {
            let e = self.a.lire().await?;
            partis = if e.montre(tant_que) { 0 } else { partis + 1 };
            if debut.elapsed() > A_TOI_MAX {
                return blocage(format!("rien de neuf depuis dix minutes : {m}"), e);
            }
            self.attendre(2.0).await;
        }
        (self.dire)(Dit::Repris);
        self.a.assurer_ouvert().await
    }

    pub async fn chercher(&self, l: &[String], (haut, bas): (f64, f64), premier: bool, defiler: bool) -> Result<Texte> {
        // en défilant, ni le titre ni le bas de l'écran (barre de recherche par-dessus la liste)
        let (haut, bas) = if defiler { (haut.max(0.1), bas.min(0.88)) } else { (haut, bas) };
        let mut e = self.a.lire().await?;
        for essai in 0..if defiler { 20 } else { 4 } {
            if let Some(t) = choisir(&e.trouver(l, haut, bas), premier) {
                if essai == 0 || !defiler {
                    return Ok(t);
                }
                // la liste glisse peut-être encore : l'appui ne ferait que l'arrêter
                self.attendre(0.6).await;
                e = self.a.lire().await?;
                if let Some(n) = choisir(&e.trouver(l, haut, bas), premier)
                    && (n.y - t.y).abs() < 0.005
                {
                    return Ok(n);
                }
            } else if defiler {
                // lentement : un glissé vif sauterait par-dessus le libellé
                self.a.glisser((0.5, 0.7), (0.5, 0.4), 900).await?;
                self.attendre(0.8).await;
                let suite = self.a.lire().await?;
                let pareil = suite.textes.iter().map(|t| &t.texte).eq(e.textes.iter().map(|t| &t.texte));
                e = suite;
                if essai > 0 && pareil {
                    break; // bas de la page
                }
            } else {
                self.attendre(1.0).await; // page encore en train d'arriver
                e = self.a.lire().await?;
            }
        }
        if let Some(t) = choisir(&e.trouver(l, haut, bas), premier) {
            return Ok(t);
        }
        blocage(format!("« {} » introuvable à l'écran", l[0].trim_start_matches('~')), e)
    }

    /// La page glisse encore un peu après un défilement : rend la ligne une fois qu'elle ne bouge plus.
    async fn immobile(&self, l: &[String], premier: bool, mut t: Texte) -> Result<(Ecran, Texte)> {
        for _ in 0..6 {
            let e = self.a.lire().await?;
            let Some(n) = choisir(&e.trouver(l, 0.1, 1.0), premier) else { return Ok((e, t)) };
            let bouge = (n.y - t.y).abs() >= 0.004;
            t = n;
            if !bouge {
                return Ok((e, t));
            }
            self.attendre(0.4).await;
        }
        Ok((self.a.lire().await?, t))
    }

    async fn regler(&self, l: &[String], voulu: bool, premier: bool) -> Result<()> {
        let t = self.chercher(l, (0.04, 1.0), premier, true).await?;
        let (mut avant, mut t) = self.immobile(l, premier, t).await?;
        for _ in 0..3 {
            if !avant.couvert(t.y) {
                break;
            }
            let (de, a) = if t.y > 0.4 { (0.6, 0.42) } else { (0.4, 0.58) };
            self.a.glisser((0.4, de), (0.4, a), 700).await?;
            self.attendre(1.0).await;
            t = self.chercher(l, (0.04, 1.0), premier, true).await?;
            (avant, t) = self.immobile(l, premier, t).await?;
        }
        let Some(etat) = avant.interrupteur_allume(t.y) else { bail!("image de l'écran illisible") };
        if etat == voulu {
            self.fait(&format!("« {} » déjà {}", t.texte, if voulu { "activé" } else { "coupé" }));
            return Ok(());
        }
        self.fait(&format!("{} « {} »", if voulu { "active" } else { "coupe" }, t.texte));
        self.a.toucher(0.88, t.y).await?;
        self.attendre(1.2).await;
        let apres = self.confirmer(&avant, voulu).await?;
        // la page a pu bouger : la ligne est recherchée à nouveau
        let y = choisir(&apres.trouver(l, 0.1, 1.0), premier).map_or(t.y, |n| n.y);
        if apres.interrupteur_allume(y) != Some(voulu) {
            return blocage(format!("« {} » n'a pas changé", t.texte), apres);
        }
        Ok(())
    }

    /// « Désactiver le Bluetooth ? » (iOS 27) : la page grisée derrière la question fait passer l'interrupteur pour
    /// éteint (Exemple, 2026-12-26). On répond, et rien n'est dit fait tant qu'une question reste à l'écran.
    async fn confirmer(&self, avant: &Ecran, voulu: bool) -> Result<Ecran> {
        let question = |e: &Ecran| e.montre("Annuler|Cancel") && !avant.montre("Annuler|Cancel");
        let mut e = self.a.lire().await?;
        if !voulu
            && question(&e)
            && let Some(t) = e.trouver(&["Désactiver".into(), "Turn Off".into()], 0.1, 1.0).into_iter().next_back()
        {
            self.fait(&format!("touche « {} »", t.texte));
            self.a.toucher(t.x, t.y).await?;
            self.attendre(1.2).await;
            e = self.a.lire().await?;
        }
        if question(&e) {
            return blocage("iOS pose une question que je ne connais pas", e);
        }
        Ok(e)
    }

    /// Le curseur est vu sur l'image : sa hauteur et son départ changent selon l'iPhone.
    async fn regler_texte(&self, n: u32) -> Result<()> {
        let mut e = self.a.lire().await?;
        let but = 0.217 + 0.558 * f64::from(n) / 6.0;
        for _ in 0..3 {
            let Some((x, y)) = e.curseur() else { return blocage("curseur de taille du texte pas trouvé", e) };
            if (x - but).abs() < 0.04 {
                return Ok(());
            }
            // au-delà du bout : le curseur s'arrête de lui-même
            let vers = [but, 0.1, 0.9][usize::from(n == 0) + 2 * usize::from(n == 6)];
            self.a.glisser((x, y), (vers, y), 700).await?;
            self.attendre(1.0).await;
            e = self.a.lire().await?;
        }
        blocage("taille du texte inchangée", e)
    }

    /// Ouvre le menu d'AssistiveTouch depuis l'écran d'accueil. Rend la place du bouton, None s'il n'est nulle part.
    pub async fn ouvrir_menu(&self) -> Result<Option<(f64, f64)>> {
        let e = self.a.lire().await?;
        // chercher le bouton sur l'image prend jusqu'à une seconde de calcul
        let vu = tokio::task::spawn_blocking(move || e.pixels.and_then(|p| p.bouton_flottant())).await?;
        for (x, y) in vu.into_iter().chain(BOUTON_PLACES) {
            if self.menu_a(x, y).await? {
                return Ok(Some((x, y)));
            }
        }
        Ok(None)
    }

    /// Touche le bouton à cet endroit. Vrai si son menu s'est ouvert ; sinon l'app ouverte par erreur est quittée.
    async fn menu_a(&self, x: f64, y: f64) -> Result<bool> {
        self.a.toucher(x, y).await?;
        self.attendre(1.5).await;
        if self.a.lire().await?.montre(BOUTON_MENU) {
            return Ok(true);
        }
        self.a.accueil().await?;
        self.attendre(1.5).await;
        Ok(false)
    }

    async fn fermer_menu(&self) -> Result<()> {
        self.a.toucher(0.5, 0.1).await?; // hors du menu : le ferme sans rien ouvrir
        self.attendre(1.0).await;
        let e = self.a.lire().await?;
        if e.montre(BOUTON_MENU) {
            return blocage("le menu d'AssistiveTouch ne se ferme pas", e);
        }
        Ok(())
    }

    /// Met le bouton à cette hauteur, depuis l'écran d'accueil. Faux si AssistiveTouch n'est pas trouvé.
    pub async fn poser_bouton(&self, voulu: f64) -> Result<bool> {
        let Some((x, y)) = self.ouvrir_menu().await? else { return Ok(false) };
        self.fermer_menu().await?;
        if (x - BOUTON_X).abs() < 0.03 && (y - voulu).abs() < 0.01 {
            return Ok(true);
        }
        self.a.porter((x, y), (BOUTON_X, voulu)).await?;
        let la = self.menu_a(BOUTON_X, voulu).await?;
        if la {
            self.fermer_menu().await?;
        }
        Ok(la)
    }
}

#[cfg(test)]
pub mod essais {
    use super::super::recette;
    use super::*;
    use std::sync::Mutex;

    type Quand = Box<dyn Fn(&mut Faux, &str) + Send>;

    /// Un iPhone de papier : des écrans nommés, et ce que chaque appui change.
    pub struct Faux {
        pub ecran: String,
        pub ecrans: HashMap<String, Vec<&'static str>>,
        pub journal: Vec<String>,
        pub apps: HashSet<String>,
        /// Appelé avec le texte touché
        pub sur: Option<Quand>,
        pub lectures: usize,
    }

    pub struct FauxIphone(pub Mutex<Faux>);

    impl FauxIphone {
        pub fn nouveau(ecran: &str, ecrans: &[(&str, &[&'static str])], sur: impl Fn(&mut Faux, &str) + Send + 'static) -> Self {
            FauxIphone(Mutex::new(Faux {
                ecran: ecran.into(),
                ecrans: ecrans.iter().map(|(n, t)| ((*n).into(), t.to_vec())).collect(),
                journal: vec![],
                apps: HashSet::new(),
                sur: Some(Box::new(sur)),
                lectures: 0,
            }))
        }
        fn note(&self, quoi: String) {
            self.0.lock().unwrap().journal.push(quoi);
        }
        pub fn journal(&self) -> Vec<String> {
            self.0.lock().unwrap().journal.clone()
        }
        fn passe(&self, quoi: &str) {
            let mut f = self.0.lock().unwrap();
            let sur = f.sur.take().unwrap();
            sur(&mut f, quoi);
            f.sur = Some(sur);
        }
    }

    impl Appareil for FauxIphone {
        async fn lire(&self) -> Result<Ecran> {
            self.passe("lire");
            let mut f = self.0.lock().unwrap();
            f.lectures += 1;
            let l = &f.ecrans[&f.ecran];
            let textes = l.iter().enumerate().map(|(i, t)| Texte { texte: (*t).into(), x: 0.5, y: 0.12 + 0.06 * i as f64 }).collect();
            Ok(Ecran { textes, ..Default::default() })
        }
        async fn toucher(&self, x: f64, y: f64) -> Result<()> {
            let texte = self.lire().await?.textes.into_iter().find(|t| (t.y - y).abs() < 0.01).map_or(format!("{x},{y}"), |t| t.texte);
            self.note(format!("touche {texte}"));
            self.passe(&texte);
            Ok(())
        }
        async fn glisser(&self, _: (f64, f64), _: (f64, f64), _: u64) -> Result<()> {
            self.note("glisse".into());
            Ok(())
        }
        async fn porter(&self, _: (f64, f64), _: (f64, f64)) -> Result<()> {
            self.note("porte".into());
            Ok(())
        }
        async fn taper(&self, t: &str) -> Result<()> {
            self.note(format!("tape {t}"));
            Ok(())
        }
        async fn code(&self) -> Result<()> {
            self.note("code".into());
            self.passe("code");
            Ok(())
        }
        async fn ouvrir(&self, url: &str, _: Option<&str>) -> Result<()> {
            self.note(format!("url {url}"));
            Ok(())
        }
        async fn fermer(&self, _: &str) -> Result<()> {
            Ok(())
        }
        async fn accueil(&self) -> Result<()> {
            self.note("accueil".into());
            Ok(())
        }
        async fn apps(&self) -> Result<HashSet<String>> {
            Ok(self.0.lock().unwrap().apps.clone())
        }
        async fn assurer_ouvert(&self) -> Result<()> {
            Ok(())
        }
    }

    pub async fn jouer(a: &FauxIphone, nom: &str, variables: &[(&str, &str)]) -> (Result<()>, Vec<String>) {
        let dit = Mutex::new(vec![]);
        let dire = |d: Dit| {
            if let Dit::AToi(m) = d {
                dit.lock().unwrap().push(m.to_owned());
            }
        };
        let m = Moteur { a, variables: variables.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect(), dire: &dire, rythme: 0.0 };
        let r = m.jouer(&recette::charger(nom).unwrap()).await;
        (r, dit.into_inner().unwrap())
    }

    /// Couper le Bluetooth ouvre une question ; une autre question arrête l'étape au lieu de la dire faite.
    #[tokio::test]
    async fn question_apres_un_interrupteur() {
        for (texte, reussi) in [("Désactiver", true), ("Effacer", false)] {
            let a = FauxIphone::nouveau(
                "question",
                &[("page", &["Bluetooth"]), ("question", &["Désactiver le Bluetooth ?", "Annuler", texte])],
                |f, t| {
                    if t == "Désactiver" {
                        f.ecran = "page".into();
                    }
                },
            );
            let dire = |_: Dit| {};
            let m = Moteur { a: &a, variables: HashMap::new(), dire: &dire, rythme: 0.0 };
            let avant = Ecran { textes: vec![Texte { texte: "Bluetooth".into(), x: 0.5, y: 0.4 }], ..Default::default() };
            assert_eq!(m.confirmer(&avant, false).await.is_ok(), reussi);
            assert_eq!(a.journal().len(), usize::from(reussi), "{:?}", a.journal());
        }
    }

    const APP: [(&str, &str); 3] = [("id_app", "1"), ("bundle", "fr.app"), ("wifi", "Maison")];

    /// Le mot de passe Apple reste à la personne : le moteur attend qu'elle l'ait tapé, sans rien toucher.
    #[tokio::test]
    async fn app_store_mot_de_passe_a_la_personne() {
        let a = FauxIphone::nouveau(
            "fiche",
            &[
                ("fiche", &["Ma banque", "Obtenir"]),
                ("feuille", &["Ma banque", "Installer"]),
                ("mdp", &["Saisissez le mot de passe afin d'autoriser", "Mot de passe"]),
                ("mdp tapé", &["Saisissez le mot de passe afin d'autoriser", "•••••"]),
                ("installe", &["Ma banque"]),
            ],
            |f, t| match (f.ecran.as_str(), t) {
                ("fiche", "Obtenir") => f.ecran = "feuille".into(),
                ("feuille", "Installer") => f.ecran = "mdp".into(),
                ("mdp", "lire") if f.lectures > 8 => f.ecran = "mdp tapé".into(),
                ("mdp tapé", "lire") if f.lectures > 12 => f.ecran = "installe".into(),
                ("installe", "lire") if f.lectures > 16 => {
                    f.apps.insert("fr.app".into());
                }
                _ => {}
            },
        );
        let (r, dit) = jouer(&a, "app_store", &APP).await;
        r.unwrap();
        assert_eq!(dit.len(), 1, "{dit:?}");
        assert!(dit[0].contains("mot de passe du compte Apple"));
        let touches: Vec<_> = a.journal().into_iter().filter(|l| !l.starts_with("url")).collect();
        assert_eq!(touches, ["touche Obtenir", "touche Installer"], "rien n'est touché ni tapé pendant la saisie");
    }

    #[tokio::test]
    async fn app_payante_jamais_achetee() {
        let a = FauxIphone::nouveau("fiche", &[("fiche", &["Un jeu", "4,99 €"])], |_, _| {});
        let (r, _) = jouer(&a, "app_store", &APP).await;
        assert!(r.unwrap_err().to_string().contains("pas reconnu"));
        assert!(a.journal().iter().all(|l| l.starts_with("url")));
    }

    #[tokio::test]
    async fn mise_a_jour_ios() {
        let ecrans: &[(&str, &[&'static str])] = &[
            ("page", &["Mise à jour logicielle", "iOS 27.3.1", "Mettre à jour"]),
            ("code", &["Tapez votre code", "Annuler"]),
            ("part", &["Mise à jour logicielle", "Mise à jour demandée…"]),
        ];
        let suite = |f: &mut Faux, t: &str| match (f.ecran.as_str(), t) {
            ("page", "Mettre à jour") => f.ecran = "code".into(),
            ("code", "code") => f.ecran = "part".into(),
            _ => {}
        };
        let a = FauxIphone::nouveau("page", ecrans, suite);
        jouer(&a, "maj_ios", &[]).await.0.unwrap();
        assert_eq!(a.journal()[1..], ["touche Mettre à jour", "code"]);
        // déjà à jour : rien à toucher
        let a = FauxIphone::nouveau("a", &[("a", &["iOS 27.3.1", "iOS est à jour"])], |_, _| {});
        jouer(&a, "maj_ios", &[]).await.0.unwrap();
        assert_eq!(a.journal().len(), 1);
    }

    #[tokio::test]
    async fn code_demande_une_seule_fois() {
        let a = FauxIphone::nouveau("code", &[("code", &["Saisissez votre code"])], |_, _| {});
        let (r, _) = jouer(&a, "touch_id_coupe", &[]).await;
        assert!(r.is_err());
        assert_eq!(a.journal().iter().filter(|l| *l == "code").count(), 1, "un code refusé n'est pas retapé");
    }

    #[tokio::test]
    async fn variable_manquante() {
        let a = FauxIphone::nouveau("a", &[("a", &["Wi-Fi"])], |_, _| {});
        let (r, _) = jouer(&a, "wifi_rejoindre", &[]).await;
        assert!(r.unwrap_err().to_string().contains("« wifi »"));
    }
}
