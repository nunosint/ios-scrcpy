//! Photos et fichiers vers l'iPhone : import dans la pellicule par le WDA du fork (POST /wda/import-media, PhotoKit,
//! seulement le droit d'ajouter), confirmé par le compte de /DCIM (AFC) ; dépôt d'un fichier par AFC (/depot de la V1).

use crate::preparer::elements;
use crate::wda::Wda;
use anyhow::{Result, anyhow, bail};
use idevice::IdeviceService;
use idevice::afc::AfcClient;
use idevice::afc::opcode::AfcFopenMode;
use idevice::house_arrest::HouseArrestClient;
use idevice::provider::IdeviceProvider;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const TYPES_MEDIAS: &[(&str, &str)] = &[
    ("jpg", "image/jpeg"), ("jpeg", "image/jpeg"), ("png", "image/png"), ("heic", "image/heic"),
    ("mp4", "video/mp4"), ("mov", "video/quicktime"), ("m4v", "video/x-m4v"),
];
/// l'import passe en base64 dans un JSON : WDA le tient en mémoire
pub const TAILLE_MAX_MEDIA: u64 = 300 * 1024 * 1024;
/// le droit d'ajouter, jamais l'accès à toute la photothèque (« Autoriser l'accès complet » n'est pas pris)
pub const BOUTONS_ACCES_PHOTOS: &[&str] = &["Autoriser", "Allow"];

/// Le type MIME d'un média accepté, d'après son extension.
pub fn type_media(chemin: &Path) -> Option<&'static str> {
    let ext = chemin.extension()?.to_str()?.to_lowercase();
    TYPES_MEDIAS.iter().find(|(e, _)| *e == ext).map(|(_, t)| *t)
}

/// Les fichiers à importer : ceux donnés, et le contenu direct des dossiers donnés, triés par nom.
pub fn medias_a_importer(entrees: &[String]) -> Result<Vec<PathBuf>> {
    let mut chemins = Vec::new();
    for entree in entrees {
        let p = PathBuf::from(entree);
        if p.is_dir() {
            let mut trouves: Vec<PathBuf> = std::fs::read_dir(&p)?
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|f| !f.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) && type_media(f).is_some())
                .collect();
            if trouves.is_empty() {
                bail!("Aucun média dans {entree}");
            }
            trouves.sort();
            chemins.extend(trouves);
        } else {
            chemins.push(p);
        }
    }
    for c in &chemins {
        if !c.is_file() {
            bail!("Fichier introuvable : {}", c.display());
        }
        if type_media(c).is_none() {
            let mut types: Vec<&str> = TYPES_MEDIAS.iter().map(|(e, _)| *e).collect();
            types.sort();
            bail!("{} : types acceptés {}", c.display(), types.join(", "));
        }
        if std::fs::metadata(c)?.len() > TAILLE_MAX_MEDIA {
            bail!("{} : plus de {} Mo", c.display(), TAILLE_MAX_MEDIA >> 20);
        }
    }
    Ok(chemins)
}

/// Le centre du bouton d'ajout à Photos dans l'arbre (libellé exact : jamais « Autoriser l'accès complet »).
pub fn bouton_acces(arbre: &Value) -> Option<(f64, f64)> {
    elements(arbre).into_iter().find_map(|e| {
        let r = &e["rect"];
        let h = r["height"].as_f64().filter(|h| *h != 0.0)?;
        BOUTONS_ACCES_PHOTOS.contains(&e["label"].as_str()?).then(|| {
            (r["x"].as_f64().unwrap_or(0.0) + r["width"].as_f64().unwrap_or(0.0) / 2.0, r["y"].as_f64().unwrap_or(0.0) + h / 2.0)
        })
    })
}

/// L'invite d'ajout à Photos : la première fois seulement pour cet iPhone. WDA reste muet tant qu'il attend la
/// réponse, puis répond de nouveau au bout d'une trentaine de secondes, l'invite toujours affichée.
pub async fn accepter_acces_photos(wda: &Wda) -> bool {
    let Ok(a) = wda.arbre(30).await else { return false };
    match bouton_acces(&a) {
        Some(p) => wda.geste(&[p], 60).await.is_ok(),
        None => false,
    }
}

/// Le nombre de fichiers de /DCIM (dossiers 100APPLE, 101APPLE…), par AFC.
pub async fn compter_dcim(provider: &dyn IdeviceProvider) -> Result<usize> {
    let mut afc = AfcClient::connect(provider).await?;
    let mut n = 0;
    for d in afc.list_dir("/DCIM").await? {
        if d.len() == 8 && d[..3].chars().all(|c| c.is_ascii_digit()) && &d[3..] == "APPLE" {
            n += afc.list_dir(format!("/DCIM/{d}")).await?.iter().filter(|f| !f.starts_with('.')).count();
        }
    }
    Ok(n)
}

/// Une erreur de connexion à WDA (il finit de se fermer ou repart) plutôt qu'un refus de sa part.
fn connexion(e: &anyhow::Error) -> bool {
    let t = format!("{e:#}").to_lowercase();
    !t.contains("wda 4") && !t.contains("wda 5") && ["port 8100", "reset", "refused", "broken", "pas de réponse", "réponse http vide"].iter().any(|m| t.contains(m))
}

/// Les fichiers dans la pellicule, un par un et confirmés. Dans l'ordre inverse : Photos classe du plus récent au
/// plus ancien, le premier choisi doit arriver en tête. Rend le message final.
pub async fn importer_dans_photos(wda: &Wda, provider: &dyn IdeviceProvider, chemins: &[PathBuf], suivi: impl Fn(usize, &str)) -> Result<String> {
    let mut avant = compter_dcim(provider).await?;
    for (fait, chemin) in chemins.iter().rev().enumerate() {
        let nom = chemin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        suivi(fait, &format!("Import de {nom}…"));
        for essai in 0..3 {
            let mut accepte = false;
            let r = {
                // lent seulement si l'invite d'accès est à l'écran : on la cherche pendant que WDA attend
                let surveiller = async {
                    tokio::time::sleep(Duration::from_secs(8)).await;
                    loop {
                        if accepter_acces_photos(wda).await {
                            accepte = true;
                        }
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                };
                tokio::select! {
                    r = wda.importer_media(chemin) => r,
                    _ = surveiller => unreachable!(),
                }
            };
            let Err(e) = r else { break };
            if format!("{e:#}").contains("WDA 404") {
                bail!("Ce WDA n'importe pas dans Photos : installe le WDA du fork à jour.");
            }
            if connexion(&e) && essai < 2 {
                let fin = Instant::now() + Duration::from_secs(15);
                while !wda.pret(Duration::from_secs(1)).await && Instant::now() < fin {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                continue;
            }
            // l'invite a pu rester affichée après le délai de WDA (« Timed out waiting for Photos permission ») :
            // elle redevient lisible quelques secondes plus tard
            let essais_invite = if format!("{e:#}").contains("Photos permission") { 5 } else { 1 };
            let mut ok = accepte;
            for _ in 0..essais_invite {
                if ok {
                    break;
                }
                ok = accepter_acces_photos(wda).await;
                if !ok && essais_invite > 1 {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            if essai == 2 || !ok {
                return Err(e);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        // Photos écrit le fichier juste après sa réponse
        let fin = Instant::now() + Duration::from_secs(15);
        let mut compte = compter_dcim(provider).await?;
        while compte < avant + 1 && Instant::now() < fin {
            tokio::time::sleep(Duration::from_millis(500)).await;
            compte = compter_dcim(provider).await?;
        }
        if compte < avant + 1 {
            bail!("{nom} n'apparaît pas dans /DCIM : import non confirmé.");
        }
        avant = compte;
    }
    let message = format!("{} média(s) dans Photos ({avant} dans /DCIM)", chemins.len());
    suivi(chemins.len(), &message);
    Ok(message)
}

/// Le dossier où déposer un fichier, comme la V1 : Documents de l'app (--vers), sinon /DCIM/100APPLE pour un
/// média, /Downloads pour le reste.
pub fn dossier_depot(nom: &str, app: bool) -> &'static str {
    let media = Path::new(nom).extension().and_then(|e| e.to_str()).map(str::to_lowercase).is_some_and(|e| {
        ["jpg", "jpeg", "png", "heic", "mov", "mp4", "m4v", "gif"].contains(&e.as_str())
    });
    if app {
        "Documents"
    } else if media {
        "/DCIM/100APPLE"
    } else {
        "/Downloads"
    }
}

/// Dépose un fichier de l'ordinateur sur l'iPhone par AFC (dans le dossier d'une app avec `app`). Rend le chemin
/// sur l'iPhone.
pub async fn deposer(provider: &dyn IdeviceProvider, chemin: &Path, app: Option<&str>) -> Result<String> {
    let nom = chemin.file_name().ok_or_else(|| anyhow!("{} : pas un fichier", chemin.display()))?.to_string_lossy().into_owned();
    let mut afc = match app {
        Some(b) => HouseArrestClient::connect(provider).await?.vend_container(b).await?,
        None => AfcClient::connect(provider).await?,
    };
    let dossier = dossier_depot(&nom, app.is_some());
    let _ = afc.mk_dir(dossier).await;
    let distant = format!("{dossier}/{nom}");
    let mut local = tokio::fs::File::open(chemin).await?;
    let mut fd = afc.open(distant.clone(), AfcFopenMode::WrOnly).await?;
    // par morceaux : un gros fichier ne passe pas par la mémoire
    let mut bloc = vec![0u8; 1 << 20];
    let r: Result<()> = async {
        use tokio::io::AsyncReadExt;
        loop {
            let n = local.read(&mut bloc).await?;
            if n == 0 {
                return Ok(());
            }
            fd.write_entire(&bloc[..n]).await?;
        }
    }
    .await;
    let ferme = fd.close().await;
    r?;
    ferme?;
    Ok(distant)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn medias_choisis_et_refuses() {
        let d = std::env::temp_dir().join(format!("scx-medias-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("vide")).unwrap();
        for n in ["b.JPG", "a.mov", ".cache.png", "note.txt"] {
            std::fs::write(d.join(n), b"x").unwrap();
        }
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let l = medias_a_importer(&[s(&d)]).unwrap();
        assert_eq!(l, [d.join("a.mov"), d.join("b.JPG")], "triés, cachés et non-médias écartés");
        assert_eq!(medias_a_importer(&[s(&d.join("vide"))]).unwrap_err().to_string(), format!("Aucun média dans {}", s(&d.join("vide"))));
        let e = medias_a_importer(&[s(&d.join("note.txt"))]).unwrap_err().to_string();
        assert!(e.ends_with("types acceptés heic, jpeg, jpg, m4v, mov, mp4, png"), "{e}");
        assert!(medias_a_importer(&[s(&d.join("absent.jpg"))]).unwrap_err().to_string().starts_with("Fichier introuvable"));
        assert_eq!(type_media(Path::new("x.HEIC")), Some("image/heic"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn seul_le_bouton_d_ajout_est_touche() {
        let a = json!({"type": "Alert", "children": [
            {"type": "Button", "label": "Autoriser l’accès complet", "rect": {"x": 0, "y": 500, "width": 270, "height": 44}},
            {"type": "Button", "label": "Ne pas autoriser", "rect": {"x": 0, "y": 550, "width": 270, "height": 44}},
            {"type": "Button", "label": "Autoriser", "rect": {"x": 60, "y": 600, "width": 270, "height": 44}},
        ]});
        assert_eq!(bouton_acces(&a), Some((195.0, 622.0)));
        let complet = json!({"type": "Alert", "children": [
            {"type": "Button", "label": "Allow Full Access", "rect": {"x": 0, "y": 500, "width": 270, "height": 44}},
            {"type": "Button", "label": "Limit Access…", "rect": {"x": 0, "y": 550, "width": 270, "height": 44}},
        ]});
        assert_eq!(bouton_acces(&complet), None);
    }

    #[test]
    fn dossier_du_depot_comme_la_v1() {
        assert_eq!(dossier_depot("a.MOV", false), "/DCIM/100APPLE");
        assert_eq!(dossier_depot("a.pdf", false), "/Downloads");
        assert_eq!(dossier_depot("a.jpg", true), "Documents");
    }

    #[test]
    fn erreurs_de_connexion_reconnues() {
        assert!(connexion(&anyhow!("port 8100 de l'iPhone : refused")));
        assert!(!connexion(&anyhow!("WDA 500 sur /wda/import-media : refused")));
    }
}
