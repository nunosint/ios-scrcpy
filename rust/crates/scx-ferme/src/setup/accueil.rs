//! L'écran d'accueil voulu : le Dock, puis chaque page dans l'ordre.

use super::ecran::Ecran;
use super::moteur::{Appareil, BOUTON_ORIGINE, BOUTON_RANGE, Moteur, blocage};
use anyhow::{Result, bail};
use plist::{Dictionary, Value as P};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, PartialEq)]
pub enum Case {
    App(String),
    Dossier(String, Vec<String>),
    /// Une case laissée vide (null dans le modèle)
    Vide,
}

impl Case {
    fn bundles(&self) -> &[String] {
        match self {
            Case::App(b) => std::slice::from_ref(b),
            Case::Dossier(_, a) => a,
            Case::Vide => &[],
        }
    }

    fn lire(v: &Value) -> Result<Case> {
        if v.is_null() {
            return Ok(Case::Vide);
        }
        if let Some(b) = v.as_str() {
            return Ok(Case::App(b.into()));
        }
        let (Some(nom), Some(apps)) = (v["dossier"].as_str(), v["apps"].as_array()) else { bail!("écran d'accueil : case illisible {v}") };
        Ok(Case::Dossier(nom.into(), apps.iter().filter_map(|a| a.as_str().map(str::to_owned)).collect()))
    }

    fn json(&self) -> Value {
        match self {
            Case::App(b) => json!(b),
            Case::Dossier(n, a) => json!({"dossier": n, "apps": a}),
            Case::Vide => Value::Null,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EcranAccueil {
    pub dock: Vec<Case>,
    pub pages: Vec<Vec<Case>>,
    /// Garder les widgets en haut de la première page (sinon ils sont retirés)
    pub widgets: bool,
}

/// Grille 4 × 6 de l'écran d'accueil, en fractions de l'écran, mesurée sur des captures : première rangée, écart,
/// distance du centre de l'icône à son nom.
#[derive(Clone, Copy)]
pub struct Grille(f64, f64, f64);

impl Grille {
    /// None : modèle pas mesuré, les icônes sont seulement mises dans l'ordre.
    pub fn de(modele: &str) -> Option<Grille> {
        Some(match modele {
            "iPhone12,8" | "iPhone14,6" => Grille(0.090, 0.1289, 0.064),
            "iPhone13,1" => Grille(0.122, 0.1168, 0.054),
            "iPhone13,2" | "iPhone14,5" => Grille(0.1188, 0.1163, 0.052),
            "iPhone11,2" | "iPhone11,8" => Grille(0.1135, 0.1171, 0.0515),
            _ => return None,
        })
    }
    fn centre(self, n: usize) -> (f64, f64) {
        (0.155 + 0.2298 * (n % 4) as f64, self.0 + self.1 * (n / 4) as f64)
    }
}

fn id(o: &Dictionary) -> Option<&str> {
    o.get("bundleIdentifier").or_else(|| o.get("displayIdentifier"))?.as_string()
}
fn est_widget(o: &Dictionary) -> bool {
    o.contains_key("elements") || o.contains_key("gridSize")
}
fn places(o: &P) -> usize {
    match o.as_dictionary().and_then(|d| d.get("gridSize")).and_then(P::as_string) {
        None => 1,
        Some("small") => 4,
        Some("medium") => 8,
        Some("large") => 16,
        Some(_) => 24,
    }
}
fn sous_apps(o: &Dictionary) -> impl Iterator<Item = &Dictionary> {
    o.get("iconLists").and_then(P::as_array).into_iter().flatten().filter_map(P::as_array).flatten().filter_map(P::as_dictionary)
}
fn pages_de(icones: &P) -> impl Iterator<Item = &Vec<P>> {
    icones.as_array().into_iter().flatten().filter_map(P::as_array)
}

impl EcranAccueil {
    pub fn lire(v: &Value) -> Result<EcranAccueil> {
        let cases = |v: &Value| v.as_array().into_iter().flatten().map(Case::lire).collect::<Result<Vec<_>>>();
        let e = EcranAccueil {
            dock: cases(&v["dock"])?,
            pages: v["pages"].as_array().into_iter().flatten().map(cases).collect::<Result<_>>()?,
            widgets: v["widgets"].as_bool().unwrap_or(false),
        };
        e.verifier()?;
        Ok(e)
    }

    pub fn json(&self) -> Value {
        let cases = |l: &Vec<Case>| l.iter().map(Case::json).collect::<Vec<_>>();
        json!({"dock": cases(&self.dock), "pages": self.pages.iter().map(cases).collect::<Vec<_>>(), "widgets": self.widgets})
    }

    fn verifier(&self) -> Result<()> {
        let vide = |l: &Vec<Case>| l.contains(&Case::Vide);
        if vide(&self.dock) || self.pages.iter().skip(1).any(vide) {
            bail!("écran d'accueil : cases vides possibles sur la première page seulement");
        }
        if self.widgets && self.pages.first().is_some_and(vide) {
            bail!("écran d'accueil : cases vides et widgets ne vont pas ensemble");
        }
        if self.dock.len() > 4 || self.pages.iter().any(|p| p.len() > 24) {
            bail!("écran d'accueil : 4 apps au plus dans le Dock, 24 par page");
        }
        let mut vus = HashSet::new();
        if let Some(b) = self.dock.iter().chain(self.pages.iter().flatten()).flat_map(Case::bundles).find(|b| !vus.insert(*b)) {
            bail!("écran d'accueil : {b} y est deux fois");
        }
        Ok(())
    }

    /// Le modèle tiré d'un iPhone déjà rangé (format d'iOS : liste de pages, la première est le Dock).
    pub fn depuis(icones: &P) -> EcranAccueil {
        let cases = |page: &Vec<P>| {
            page.iter()
                .filter_map(|e| {
                    let o = e.as_dictionary().filter(|o| !est_widget(o))?;
                    if o.contains_key("iconLists") {
                        let nom = o.get("displayName").and_then(P::as_string).unwrap_or("Dossier");
                        return Some(Case::Dossier(nom.into(), sous_apps(o).filter_map(id).map(str::to_owned).collect()));
                    }
                    id(o).map(|b| Case::App(b.into()))
                })
                .collect::<Vec<_>>()
        };
        let mut pages: Vec<_> = pages_de(icones).map(cases).collect();
        EcranAccueil {
            dock: if pages.is_empty() { vec![] } else { pages.remove(0) },
            pages,
            widgets: pages_de(icones).flatten().any(|o| o.as_dictionary().is_some_and(est_widget)),
        }
    }

    /// Une seule app par groupe : celle que l'iPhone a déjà prend la place prévue pour l'autre.
    pub fn choisir(&mut self, groupes: &[Vec<String>], presentes: &HashSet<String>) {
        for g in groupes {
            let Some(la) = g.iter().find(|b| presentes.contains(*b)) else { continue };
            for c in self.dock.iter_mut().chain(self.pages.iter_mut().flatten()) {
                if matches!(c, Case::App(b) if g.contains(b)) {
                    *c = Case::App(la.clone());
                }
            }
        }
    }

    /// iOS tasse les icônes : il ne connaît pas les cases vides. `ordre` dit donc quelle icône (sa case dans le modèle)
    /// lui donner à chaque rang de la première page, pour qu'il ne reste ensuite que des glissements vers une case
    /// voisine et vide : passer sur une icône déjà posée crée un dossier (vu sur trois 12 mini le 24/12/2026).
    /// Une app absente laisse sa case vide au lieu de décaler les suivantes.
    pub fn plan(&self, absentes: &[String]) -> (Vec<usize>, Vec<(usize, usize)>) {
        let Some(page) = self.pages.first().filter(|p| !self.widgets && p.contains(&Case::Vide)) else { return (vec![], vec![]) };
        let la: Vec<usize> = (0..page.len()).filter(|i| page[*i].bundles().iter().any(|b| !absentes.contains(b))).collect();
        if la.is_empty() {
            return (vec![], vec![]);
        }
        // à l'envers, de l'écran voulu vers l'écran tassé
        let mut qui: HashMap<usize, usize> = la.iter().map(|i| (*i, *i)).collect();
        let mut glissements = Vec::new();
        // Amène une icône de cette case dans le trou le plus proche avant `fin`, en décalant celles du chemin.
        let mut boucher = |qui: &mut HashMap<usize, usize>, depart: usize, fin: usize, debut: usize| -> bool {
            let mut avant = HashMap::from([(depart, depart)]);
            let mut file = VecDeque::from([depart]);
            while let Some(c) = file.pop_front() {
                if c < fin && !qui.contains_key(&c) {
                    let mut c = c;
                    while avant[&c] != c {
                        let p = avant[&c];
                        if let Some(icone) = qui.remove(&p) {
                            qui.insert(c, icone);
                            glissements.push((c, p));
                        }
                        c = p;
                    }
                    return true;
                }
                let voisines = [(c > 3).then(|| c - 4), (c % 4 > 0).then(|| c - 1), (c % 4 < 3).then_some(c + 1), (c < 20).then_some(c + 4)];
                for n in voisines.into_iter().flatten().filter(|n| *n >= debut) {
                    if let std::collections::hash_map::Entry::Vacant(e) = avant.entry(n) {
                        e.insert(c);
                        file.push_back(n);
                    }
                }
            }
            false
        };
        // Le premier geste fait resserrer par iOS les icônes qui suivent celle qu'on prend ; ensuite plus rien ne bouge
        // (essai geste par geste sur un 12 mini, iOS 27.2.1). Il doit donc prendre la dernière.
        let derniere = la.len() - 1;
        while let Some(c) = qui.keys().copied().filter(|c| *c >= derniere).min() {
            if (0..derniere).all(|i| qui.contains_key(&i)) || !boucher(&mut qui, c, derniere, 0) {
                break;
            }
        }
        while !qui.contains_key(&derniere) {
            let Some(c) = qui.keys().copied().max() else { break };
            if !boucher(&mut qui, c, la.len(), derniere) {
                break;
            }
        }
        glissements.reverse();
        ((0..la.len()).filter_map(|i| qui.get(&i).copied()).collect(), glissements)
    }

    /// Reprend les icônes de cet iPhone dans l'ordre du modèle. Les apps hors modèle vont sur des pages à la fin :
    /// aucune ne disparaît. Rend aussi les apps du modèle absentes de l'iPhone.
    pub fn ranger(&self, actuel: &P) -> (P, Vec<String>) {
        let mut dispo: HashMap<String, P> = HashMap::new();
        let (mut ordre, mut gardes, mut absentes) = (vec![], vec![], vec![]);
        for o in pages_de(actuel).flatten().filter_map(P::as_dictionary) {
            if est_widget(o) {
                gardes.push(P::Dictionary(o.clone()));
                continue;
            }
            let apps: Vec<&Dictionary> = if o.contains_key("iconLists") { sous_apps(o).collect() } else { vec![o] };
            for a in apps {
                if let Some(i) = id(a)
                    && dispo.insert(i.to_owned(), P::Dictionary(a.clone())).is_none()
                {
                    ordre.push(i.to_owned());
                }
            }
        }
        let mut convertir = |l: &Vec<Case>| -> Vec<P> {
            let mut prendre = |b: &String| {
                let o = dispo.remove(b);
                if o.is_none() {
                    absentes.push(b.clone());
                }
                o
            };
            l.iter()
                .filter_map(|c| match c {
                    Case::Vide => None,
                    Case::App(b) => prendre(b),
                    Case::Dossier(nom, apps) => {
                        let a: Vec<P> = apps.iter().filter_map(&mut prendre).collect();
                        if a.is_empty() {
                            return None;
                        }
                        let mut d = Dictionary::new();
                        d.insert("displayName".into(), nom.as_str().into());
                        d.insert("listType".into(), "folder".into());
                        d.insert("iconLists".into(), P::Array(a.chunks(9).map(|p| P::Array(p.to_vec())).collect()));
                        Some(P::Dictionary(d))
                    }
                })
                .collect()
        };
        let mut sortie = vec![convertir(&self.dock)];
        let mut corps: Vec<Vec<P>> = self.pages.iter().map(&mut convertir).collect();
        let (ordre1, _) = self.plan(&absentes);
        if !ordre1.is_empty() {
            let mut rangs = ordre1.clone();
            rangs.sort_unstable();
            corps[0] = ordre1.iter().filter_map(|c| corps[0].get(rangs.binary_search(c).ok()?).cloned()).collect();
        }
        if self.widgets && !gardes.is_empty() {
            // widgets en tête de la première page ; ce qui ne tient plus passe au début de la page suivante
            if corps.is_empty() {
                corps.push(vec![]);
            }
            corps[0].splice(0..0, gardes);
            let mut i = 0;
            while i < corps.len() {
                let mut pris = 0;
                let coupe = corps[i].iter().position(|o| {
                    pris += places(o);
                    pris > 24
                });
                if let Some(c) = coupe.filter(|c| *c > 0) {
                    let trop = corps[i].split_off(c);
                    if i + 1 == corps.len() {
                        corps.push(vec![]);
                    }
                    corps[i + 1].splice(0..0, trop);
                }
                i += 1;
            }
        }
        sortie.extend(corps.into_iter().filter(|p| !p.is_empty()));
        let reste: Vec<P> = ordre.iter().filter_map(|b| dispo.remove(b)).collect();
        sortie.extend(reste.chunks(24).map(<[P]>::to_vec));
        (P::Array(sortie.into_iter().map(P::Array).collect()), absentes)
    }
}

/// iOS 27 n'a plus de bouton OK : en mode édition, l'heure quitte la barre d'état.
fn heure(e: &Ecran) -> bool {
    let deux_points = |t: &str| t.as_bytes().windows(4).any(|o| o[0].is_ascii_digit() && o[1] == b':' && o[2].is_ascii_digit() && o[3].is_ascii_digit());
    e.textes.iter().any(|t| t.y < 0.05 && deux_points(&t.texte))
}

/// Les cases vides du modèle : les icônes voisines y sont glissées une à une, puis la page est relue.
pub async fn placer<A: Appareil>(m: &Moteur<'_, A>, g: Grille, e: &EcranAccueil, absentes: &[String]) -> Result<()> {
    let (ordre, glissements) = e.plan(absentes);
    if glissements.is_empty() {
        return Ok(());
    }
    m.a.assurer_ouvert().await?;
    for _ in 0..2 {
        m.a.accueil().await?; // la première page
        m.attendre(1.2).await;
    }
    // sur la rangée vide, le bouton AssistiveTouch couvrirait une icône à prendre
    if !m.poser_bouton(BOUTON_ORIGINE).await? {
        bail!("bouton AssistiveTouch introuvable : il serait glissé à la place d'une icône (coche « Accès facile coupé, AssistiveTouch activé »)");
    }
    // mode édition, par un appui long sur une case libre, à côté du bouton AssistiveTouch
    let mut libre = g.centre(ordre.len());
    if ordre.len() % 4 == 3 {
        libre.0 -= 0.1;
    }
    m.a.porter(libre, libre).await?;
    let edition = m.a.lire().await?;
    if heure(&edition) {
        return blocage("mode édition de l'écran d'accueil pas ouvert", edition);
    }
    for (de, vers) in glissements {
        m.a.porter(g.centre(de), g.centre(vers)).await?;
    }
    m.a.accueil().await?; // quitte le mode édition
    m.attendre(1.5).await;
    let fin = m.a.lire().await?;
    if !heure(&fin) {
        return blocage("l'écran d'accueil est resté en mode édition", fin);
    }
    for n in 0..24 {
        let (x, y) = g.centre(n);
        let nom = fin.textes.iter().any(|t| (t.x - x).abs() < 0.08 && (t.y - y - g.2).abs() < 0.02);
        if nom != ordre.contains(&n) {
            return blocage(format!("écran d'accueil : la case {} devrait être {}", n + 1, if nom { "vide" } else { "occupée" }), fin);
        }
    }
    // il couvre la dernière case : sur la rangée vide s'il y en a une
    if ordre.contains(&23) && !ordre.contains(&15) && !m.poser_bouton(BOUTON_RANGE).await? {
        bail!("icônes en place, mais le bouton AssistiveTouch couvre encore la dernière case");
    }
    Ok(())
}

#[cfg(test)]
mod essais {
    use super::*;

    fn app(b: &str) -> P {
        P::Dictionary(Dictionary::from_iter([("bundleIdentifier", P::from(b)), ("displayName", P::from(b))]))
    }
    fn widget(taille: &str) -> P {
        P::Dictionary(Dictionary::from_iter([("gridSize", P::from(taille)), ("elements", P::Array(vec![]))]))
    }
    fn ecran(v: Value) -> EcranAccueil {
        EcranAccueil::lire(&v).unwrap()
    }

    #[test]
    fn rangement() {
        let dossier = P::Dictionary(Dictionary::from_iter([
            ("displayName", P::from("Utilitaires")),
            ("listType", P::from("folder")),
            ("iconLists", P::Array(vec![P::Array(vec![app("c"), app("d")])])),
        ]));
        let actuel = P::Array(vec![
            P::Array(vec![app("tel"), app("safari")]),
            P::Array(vec![widget("small"), app("a"), app("b")]),
            P::Array(vec![dossier, app("e")]),
        ]);
        let m = ecran(json!({"dock": ["b", "tel"], "pages": [["e", {"dossier": "Réseaux", "apps": ["a", "absente"]}]], "widgets": true}));
        let (icones, absentes) = m.ranger(&actuel);
        assert_eq!(absentes, ["absente"]);
        assert_eq!(
            EcranAccueil::depuis(&icones).json(),
            json!({"dock": ["b", "tel"], "pages": [["e", {"dossier": "Réseaux", "apps": ["a"]}], ["safari", "c", "d"]], "widgets": true})
        );
        let sans = ecran(json!({"dock": [], "pages": []}));
        assert!(!EcranAccueil::depuis(&sans.ranger(&actuel).0).widgets);
    }

    #[test]
    fn widgets_et_page_pleine() {
        let noms: Vec<String> = (0..24).map(|i| format!("x{i}")).collect();
        let mut page = vec![widget("medium")];
        page.extend(noms.iter().map(|n| app(n)));
        let m = ecran(json!({"dock": [], "pages": [noms], "widgets": true}));
        let (icones, _) = m.ranger(&P::Array(vec![P::Array(vec![]), P::Array(page)]));
        assert_eq!(pages_de(&icones).skip(1).map(Vec::len).collect::<Vec<_>>(), [17, 8], "8 cases de widget + 16 apps, puis la suite");
    }

    #[test]
    fn modeles_refuses() {
        for v in [
            json!({"pages": [["a"], ["a"]]}),
            json!({"dock": ["a", "b", "c", "d", "e"]}),
            json!({"pages": [["a"], [null, "b"]]}),
            json!({"pages": [["a", null]], "widgets": true}),
            json!({"pages": [[12]]}),
        ] {
            assert!(EcranAccueil::lire(&v).is_err(), "{v}");
        }
    }

    /// Quelles que soient les apps absentes : chaque glissement va dans une case voisine et vide, et l'écran final est
    /// le bon.
    #[test]
    fn glissements_vers_une_voisine_vide() {
        let noms: Vec<String> = (0..24).map(|i| format!("a{i}")).collect();
        let mut cases: Vec<Value> = noms.iter().map(|n| json!(n)).collect();
        cases[15] = Value::Null;
        let m = ecran(json!({"pages": [cases]}));
        assert_eq!(m.plan(&[]).1.len(), 4);
        for essai in 0..300usize {
            let absentes: Vec<String> = (0..24).filter(|i| (i * 7 + essai * 13) % 11 < essai % 6).map(|i| noms[i].clone()).collect();
            let presentes: Vec<&String> = noms.iter().filter(|n| *n != "a15" && !absentes.contains(n)).collect();
            let (icones, _) = m.ranger(&P::Array(vec![P::Array(vec![]), P::Array(presentes.iter().map(|n| app(n)).collect())]));
            let page = pages_de(&icones).nth(1).cloned().unwrap_or_default();
            let mut ecran: HashMap<usize, String> = page.iter().enumerate().map(|(i, o)| (i, id(o.as_dictionary().unwrap()).unwrap().to_owned())).collect();
            assert_eq!(ecran.len(), presentes.len());
            for (k, (de, vers)) in m.plan(&absentes).1.into_iter().enumerate() {
                assert!(k > 0 || de == presentes.len() - 1, "iOS resserrerait les suivantes");
                assert!(!ecran.contains_key(&vers), "case occupée");
                assert!(de.abs_diff(vers) == 4 || (de.abs_diff(vers) == 1 && de / 4 == vers / 4), "{de} → {vers}");
                let i = ecran.remove(&de).unwrap();
                ecran.insert(vers, i);
            }
            let attendu: HashMap<usize, String> = presentes.iter().map(|n| (noms.iter().position(|x| x == *n).unwrap(), (*n).clone())).collect();
            assert_eq!(ecran, attendu, "essai {essai}");
        }
    }

    #[test]
    fn une_seule_app_au_choix() {
        let g = [vec!["banque1".to_owned(), "banque2".to_owned()]];
        let dock = |presentes: &[&str]| {
            let mut e = ecran(json!({"dock": ["a", "banque2"]}));
            e.choisir(&g, &presentes.iter().map(|s| (*s).to_owned()).collect());
            e.json()["dock"].clone()
        };
        assert_eq!(dock(&["a", "banque1"]), json!(["a", "banque1"]));
        assert_eq!(dock(&["a", "banque2"]), json!(["a", "banque2"]));
        assert_eq!(dock(&["a"]), json!(["a", "banque2"]));
    }

    #[test]
    fn heure_de_la_barre_d_etat() {
        let e = |t: &str| Ecran { textes: vec![super::super::ecran::Texte { texte: t.into(), x: 0.5, y: 0.02 }], ..Default::default() };
        assert!(heure(&e("19:42")) && heure(&e("Free 9:05")));
        assert!(!heure(&e("OK")) && !heure(&e("a : b")));
    }
}
