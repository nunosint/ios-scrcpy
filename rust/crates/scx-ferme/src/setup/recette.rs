//! Recettes jouées sur un iPhone, une par réglage : `crates/scx-ferme/recettes/*.json`. Même format que
//! ios-configurateur, dont elles viennent.
//!
//! Un libellé est le texte entier vu à l'écran ; « ~morceau » : contenu ; « a|b » : l'un ou l'autre ;
//! « {variable} » : rempli au moment de jouer.

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// Un geste (un objet JSON, une seule sorte de geste par objet).
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Ouvre une page (prefs:…, itms-apps:…) dans une app, sans toucher l'écran
    Url(String, Option<String>),
    /// Ferme une app, pour repartir de son premier écran
    Fermer(String),
    Accueil,
    /// Ouvre le menu d'AssistiveTouch, où que soit son bouton, depuis l'écran d'accueil
    MenuAssistance,
    /// Touche un libellé ; défile pour le trouver si `defiler`. `premier` : le plus haut (sinon le plus bas).
    /// `x` : touche plutôt à cet endroit de la ligne (le bouton ⓘ à droite d'un réseau).
    Toucher { libelles: Vec<String>, zone: (f64, f64), premier: bool, defiler: bool, x: Option<f64> },
    /// Touche un point de l'écran (fractions), pour une icône sans texte
    Point(f64, f64),
    Glisser([f64; 4]),
    /// Appui long (1,2 s)
    Appui(f64, f64),
    /// Met l'interrupteur de cette ligne dans l'état voulu, et vérifie qu'il y est
    Interrupteur { libelles: Vec<String>, allume: bool, premier: bool },
    /// Curseur de « Taille du texte » : 0 (le plus petit) à 6
    TailleTexte(u32),
    Taper(String),
    /// Le code de l'iPhone, tapé par sa session : jamais lu ni noté ici
    Code,
    Verifier(String, String),
    AttendreTexte(String),
    Attendre(u64),
    /// La personne fait quelque chose sur l'iPhone ; la suite reprend quand l'écran ne montre plus ce texte
    AToi(String, String),
}

/// « Quand l'écran montre tout ceci (et rien de `sauf`), fais cela. » La première règle qui correspond l'emporte ;
/// au-delà de `max` fois, l'écran ne réagit pas et on s'arrête.
#[derive(Debug, Clone)]
pub struct Regle {
    pub quand: Vec<String>,
    pub sauf: Vec<String>,
    pub faire: Vec<Action>,
    pub max: u32,
}

#[derive(Debug, Clone)]
pub struct Recette {
    pub nom: String,
    pub etapes: Vec<Action>,
    pub regles: Vec<Regle>,
    /// Terminé quand l'écran montre tout ceci, et rien de `fini_sauf`
    pub fini: Option<Vec<String>>,
    pub fini_sauf: Vec<String>,
    /// Terminé quand il n'y a plus aucun texte sous la barre d'état, deux lectures de suite
    pub fini_vide: bool,
    /// Terminé quand cette app est installée
    pub fini_app: Option<String>,
    /// Arrêt immédiat si l'écran montre l'un de ces textes
    pub echec: Vec<String>,
    /// Secondes sans écran reconnu avant d'abandonner
    pub patience: f64,
    pub apres: Vec<Action>,
}

macro_rules! recettes {
    ($($nom:literal)*) => { &[$(($nom, include_str!(concat!("../../recettes/", $nom, ".json")))),*] };
}

const RECETTES: &[(&str, &str)] = recettes![
    "accessoires_toujours" "airdrop_coupe" "apparence_clair" "apparence_sombre" "app_store" "apres_maj"
    "assistivetouch_coupe" "batterie" "bluetooth_coupe" "cellulaire_arriere_plan_wifi" "cellulaire_faibles_donnees"
    "cellulaire_faibles_donnees_ios18" "cellulaire_icloud_coupe" "cellulaire_icloud_coupe_ios18" "en_veille_coupe"
    "face_id_app_store_coupe" "maj_apps_coupees" "maj_ios" "maj_ios_coupees" "mode_lune" "nom_ferme" "police_petite"
    "rotation" "suivi_coupe" "touch_id_coupe" "touch_id_supprime" "toucher" "true_tone_coupe"
    "tunnel_autoriser" "tunnel_retirer"
    "verrouillage_auto_jamais" "widgets_gauche_retires" "wifi_auto_coupe" "wifi_rejoindre"
];

pub fn existe(nom: &str) -> bool {
    RECETTES.iter().any(|(n, _)| *n == nom)
}

pub fn charger(nom: &str) -> Result<Recette> {
    let (_, texte) = RECETTES.iter().find(|(n, _)| *n == nom).with_context(|| format!("recette inconnue : {nom}"))?;
    lire(texte).with_context(|| format!("recette {nom}"))
}

fn textes(v: &Value) -> Result<Vec<String>> {
    v.as_array()
        .and_then(|a| a.iter().map(|x| x.as_str().map(str::to_owned)).collect())
        .with_context(|| format!("liste de textes attendue : {v}"))
}

fn fractions<const N: usize>(v: &Value) -> Result<[f64; N]> {
    let l: Vec<f64> = v.as_array().map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
    let l: [f64; N] = l.try_into().ok().with_context(|| format!("{N} nombres attendus : {v}"))?;
    if l.iter().any(|x| !(0.0..=1.0).contains(x)) {
        bail!("entre 0 et 1 : {v}");
    }
    Ok(l)
}

fn action(v: &Value) -> Result<Action> {
    let o = v.as_object().context("geste : objet attendu")?;
    const OPTIONS: [&str; 8] = ["app", "zone", "premier", "defiler", "x", "allume", "sinon", "tantQue"];
    let mut sortes = o.keys().filter(|k| !OPTIONS.contains(&k.as_str()));
    let (Some(sorte), None) = (sortes.next(), sortes.next()) else { bail!("un seul geste par objet : {v}") };
    let x = &o[sorte];
    let texte = |cle: &str| v[cle].as_str().map(str::to_owned).with_context(|| format!("« {cle} » attendu : {v}"));
    let oui = |cle: &str| v[cle].as_bool().unwrap_or(false);
    Ok(match sorte.as_str() {
        "url" => Action::Url(texte("url")?, v["app"].as_str().map(str::to_owned)),
        "fermer" => Action::Fermer(texte("fermer")?),
        "accueil" => Action::Accueil,
        "menuAssistance" => Action::MenuAssistance,
        "toucher" => {
            let zone = if v["zone"].is_null() { [0.04, 1.0] } else { fractions(&v["zone"])? };
            Action::Toucher { libelles: textes(x)?, zone: (zone[0], zone[1]), premier: oui("premier"), defiler: oui("defiler"), x: v["x"].as_f64() }
        }
        "point" => fractions(x).map(|[x, y]| Action::Point(x, y))?,
        "glisser" => Action::Glisser(fractions(x)?),
        "appui" => fractions(x).map(|[x, y]| Action::Appui(x, y))?,
        "interrupteur" => Action::Interrupteur {
            libelles: textes(x)?,
            allume: v["allume"].as_bool().context("« allume » attendu")?,
            premier: oui("premier"),
        },
        "tailleTexte" => Action::TailleTexte(x.as_u64().filter(|n| *n <= 6).context("tailleTexte : 0 à 6")? as u32),
        "taper" => Action::Taper(texte("taper")?),
        "secret" if x == "code_iphone" => Action::Code,
        "verifier" => {
            let t = texte("verifier")?;
            let sinon = v["sinon"].as_str().map_or_else(|| format!("« {t} » n'est pas à l'écran"), str::to_owned);
            Action::Verifier(t, sinon)
        }
        "attendreTexte" => Action::AttendreTexte(texte("attendreTexte")?),
        "attendre" => Action::Attendre(x.as_u64().context("attendre : ms")?),
        "aToi" => Action::AToi(texte("aToi")?, texte("tantQue")?),
        _ => bail!("geste inconnu : {v}"),
    })
}

fn actions(v: &Value) -> Result<Vec<Action>> {
    v.as_array().map(|a| a.iter().map(action).collect()).unwrap_or(Ok(vec![]))
}

fn lire(texte: &str) -> Result<Recette> {
    let v: Value = serde_json::from_str(texte)?;
    let liste = |v: &Value| if v.is_null() { Ok(vec![]) } else { textes(v) };
    let mut regles = Vec::new();
    for r in v["regles"].as_array().into_iter().flatten() {
        regles.push(Regle {
            quand: textes(&r["quand"])?,
            sauf: liste(&r["sauf"])?,
            faire: actions(&r["faire"])?,
            max: r["max"].as_u64().unwrap_or(1) as u32,
        });
    }
    Ok(Recette {
        nom: v["nom"].as_str().context("« nom » attendu")?.to_owned(),
        etapes: actions(&v["etapes"])?,
        regles,
        fini: if v["fini"].is_null() { None } else { Some(textes(&v["fini"])?) },
        fini_sauf: liste(&v["finiSauf"])?,
        fini_vide: v["finiVide"].as_bool().unwrap_or(false),
        fini_app: v["finiApp"].as_str().map(str::to_owned),
        echec: liste(&v["echec"])?,
        patience: v["patience"].as_f64().unwrap_or(15.0),
        apres: actions(&v["apres"])?,
    })
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn toutes_les_recettes_se_lisent() {
        for (nom, _) in RECETTES {
            let r = charger(nom).unwrap_or_else(|e| panic!("{e:#}"));
            assert!(!r.nom.is_empty(), "{nom}");
        }
        let sur_disque = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/recettes")).unwrap().count();
        assert_eq!(sur_disque, RECETTES.len(), "une recette du dossier n'est pas dans la liste");
    }

    #[test]
    fn aucun_mot_de_passe_apple() {
        assert!(lire(r#"{"nom":"a","etapes":[{"secret":"compte"}]}"#).is_err());
        assert!(lire(r#"{"nom":"a","etapes":[{"toucher":["a"],"fermer":"b"}]}"#).is_err(), "un seul geste");
        assert!(lire(r#"{"nom":"a","etapes":[{"glisser":[0.5,0.7,0.5,4]}]}"#).is_err());
    }
}
