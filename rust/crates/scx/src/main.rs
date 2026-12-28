//! `scx` : ios-scrcpy en Rust. Liste, diagnostic, session, ferme, compte Apple, et les commandes de supervision
//! de la V1 (infos, journal, apps, fichiers, activité, arbre, enregistrement, relance USB).

mod distant;
mod enregistrement;
mod plantages;
mod service;
mod supervision;
mod usb;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Parser, Subcommand};
use serde_json::json;

#[derive(Parser)]
#[command(name = "scx", version, about = "ios-scrcpy en Rust")]
struct Options {
    #[command(subcommand)]
    commande: Commande,
}

/// L'iPhone visé : par l'USB, ou par une session en cours (son API HTTP, comme --distant de la V1).
#[derive(Args, Clone, Default)]
struct Cible {
    /// iPhone visé (sinon le seul branché)
    #[arg(short, long, global = true)]
    udid: Option<String>,
    /// Passer par une session en cours : http://hote:port?jeton=… (ou hote:port, 8700 par défaut)
    #[arg(long, alias = "distant", global = true, value_name = "ADRESSE")]
    session: Option<String>,
    /// Trouver la session de l'iPhone -u dans cette ferme (port de ferme.json, jeton de journaux/jetons.json)
    #[arg(long, global = true, value_name = "FERME.json")]
    ferme: Option<String>,
}

#[derive(Subcommand)]
enum ActionApps {
    /// Les apps installées (par défaut)
    Liste,
    /// Installe une app (.ipa)
    Installer { ipa: PathBuf },
    /// Désinstalle une app
    Desinstaller { bundle: String },
    /// Ferme une app ouverte (tue ses processus)
    Fermer { bundle: String },
}

#[derive(Subcommand)]
enum ActionFichiers {
    /// Le contenu d'un dossier de l'iPhone (par défaut /, ou Documents avec --vers)
    Liste { dossier: Option<String> },
    /// Dépose des fichiers (photo/vidéo : /DCIM/100APPLE ; autre : /Downloads ; --vers : Documents de l'app)
    Envoyer {
        #[arg(required = true)]
        fichiers: Vec<PathBuf>,
        /// Dossier de l'iPhone où les mettre
        #[arg(long)]
        dossier: Option<String>,
    },
    /// Récupère un fichier de l'iPhone (dans SORTIE, ou ici sous son nom)
    Recuperer { chemin: String, sortie: Option<PathBuf> },
    /// Supprime un fichier (ou un dossier vide) de l'iPhone
    Supprimer { chemin: String },
}

#[derive(Subcommand)]
enum ActionApple {
    /// Enregistre où est la clé d'API (le fichier .p8 reste où il est)
    Configurer {
        /// Fichier AuthKey_XXXX.p8
        #[arg(long)]
        cle: String,
        /// Identifiant de la clé (sinon tiré du nom du fichier)
        #[arg(long)]
        id: Option<String>,
        /// Émetteur (UUID d'App Store Connect › Utilisateurs et accès › Intégrations)
        #[arg(long)]
        emetteur: String,
    },
    /// Vérifie la clé ; iPhones inscrits sur 100, en traitement, certificats et profils
    Etat,
    /// État d'un iPhone chez Apple
    Iphone { udid: String },
    /// Inscrit un iPhone au compte
    Inscrire {
        udid: String,
        #[arg(long)]
        nom: String,
    },
    /// Crée le certificat de développement de scx (clé privée gardée sur cette machine)
    Certificat,
    /// (Re)fait le profil « scx WDA » avec tous les iPhones actifs
    Profil,
    /// Signe WDA avec le certificat et le profil de scx (sans Xcode)
    SignerWda {
        /// IPA de WDA à re-signer
        #[arg(long, default_value = "~/.config/ios-scrcpy/wda.ipa")]
        ipa: String,
        /// IPA signée produite
        #[arg(long)]
        sortie: String,
    },
    /// Prépare le tunnel (wda/tunnel) : ses deux identifiants d'app et ses deux profils, avec tous les iPhones actifs
    Tunnel,
    /// Signe l'app du tunnel et son extension
    SignerTunnel {
        /// IPA non signée (wda/sortie/tunnel-non-signe.ipa)
        #[arg(long)]
        ipa: String,
        #[arg(long)]
        sortie: String,
    },
    /// Profils et certificats périmés ou invalides du compte (tous types) ; --supprimer les retire chez Apple
    Menage {
        #[arg(long)]
        supprimer: bool,
        /// Prend aussi tout ce qui expire avant cette date (AAAA-MM-JJ), même valide : ménage des anciens
        #[arg(long)]
        avant: Option<String>,
    },
    /// Suit le traitement d'un iPhone en direct jusqu'à ce qu'Apple l'active
    Suivre {
        udid: String,
        /// Secondes entre deux questions à Apple
        #[arg(long, default_value_t = 60)]
        pas: u64,
    },
}

#[derive(Subcommand)]
enum ActionTunnel {
    /// Version installée et état réel du tunnel
    Etat,
    /// Installe ou met à jour l'app du tunnel (IPA signée)
    Installer { ipa: PathBuf },
    /// Donne le proxy à l'app et l'ouvre à l'écran : iOS demande l'autorisation la première fois
    Poser,
    /// Où en est l'app depuis « poser » ou « retirer »
    Etape,
    /// Change le proxy d'un tunnel qui tourne, sans rien ouvrir
    Changer,
    /// Adresse IP vue de l'extérieur, à travers le proxy
    Verifier,
    /// Remonte un tunnel tombé, sans rien ouvrir à l'écran
    Relancer,
    /// Enlève le tunnel : l'iPhone ressort alors par son propre réseau
    Retirer,
}

#[derive(Subcommand)]
enum Commande {
    /// Les iPhones branchés en USB
    Liste,
    /// La session d'un iPhone (vidéo H.264 de WDA, doigt HID, page web) : remplace ios_scrcpy.py pour la ferme
    Session(scx_session::Options),
    /// Tient WDA en vie pour les sessions (--garder-wda) : lancé par la session elle-même
    #[command(hide = true)]
    WdaGarde {
        #[arg(short, long)]
        udid: String,
        #[arg(long)]
        bundle: String,
    },
    /// Lit l'état de chaque iPhone sans rien changer (jumelage, mode développeur, image, WDA, batterie, tunnel)
    Diag {
        /// UDID à examiner (plusieurs possibles)
        #[arg(short, long)]
        udid: Vec<String>,
        /// Tous les iPhones branchés (jamais sur un Mac où un iPhone perso est branché)
        #[arg(long)]
        tous: bool,
        /// Sortie JSON
        #[arg(long)]
        json: bool,
    },
    /// Lance WDA par XCTest, attend qu'il réponde, mesure, puis l'arrête après --garder secondes
    Wda {
        #[arg(short, long)]
        udid: String,
        #[arg(long, default_value = "com.nunosint.iphonecontrol.wda.xctrunner")]
        bundle: String,
        #[arg(long, default_value_t = 10)]
        garder: u64,
        /// Ferme d'abord le WDA qui tournerait déjà (pour mesurer un vrai démarrage à froid)
        #[arg(long)]
        froid: bool,
        /// Ferme WDA sur l'iPhone à la fin (sinon il reste en veille, comme --garder-wda)
        #[arg(long)]
        fermer: bool,
    },
    /// Compte Apple développeur : iPhones inscrits, traitement, certificats, profils
    Apple {
        #[command(subcommand)]
        action: ActionApple,
    },
    /// Chef de ferme : garde en service chaque iPhone de ferme.json (remplace « ios_scrcpy.py --ferme »)
    Ferme {
        /// Fichier de la ferme (même format que la ferme Python)
        config: String,
        #[arg(long, default_value_t = 8700)]
        port: u16,
        #[arg(long, default_value = "127.0.0.1")]
        ecoute: String,
        /// Jeton de l'API (sinon SCX_JETON)
        #[arg(long, env = "SCX_JETON", default_value = "")]
        jeton: String,
        #[arg(long, default_value = "~/ios-scrcpy/archive/v1/.venv/bin/python")]
        python: String,
        #[arg(long, default_value = "~/ios-scrcpy/archive/v1/ios_scrcpy.py")]
        script: String,
        /// Image développeur pour les iPhones adoptés
        #[arg(long, default_value = "~/.local/share/scx/ddi")]
        images: String,
        /// WDA signé installé par les sessions ; re-signé quand un iPhone n'est pas dans son profil
        #[arg(long, default_value = "~/.config/ios-scrcpy/wda.ipa")]
        ipa_wda: String,
    },
    /// Tient la ferme en marche sans systemd (serveur Windows) ; créer « arret-demande » à côté de ferme.json l'arrête
    FermeService {
        config: String,
        /// Options passées telles quelles à « scx ferme »
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        options: Vec<String>,
    },
    /// Monte l'image développeur (signée par Apple pour cet iPhone) si elle ne l'est pas
    Image {
        #[arg(short, long)]
        udid: String,
        /// Dossier des fichiers de l'image (Image.dmg, Image.trustcache, BuildManifest.plist)
        #[arg(long, default_value = "~/.local/share/scx/ddi")]
        dossier: String,
    },
    /// Affiche le registre matériel de la batterie (débogage)
    Registre {
        #[arg(short, long)]
        udid: String,
    },
    /// Demande « Se fier » à l'iPhone et attend qu'on touche le bouton
    Jumeler {
        #[arg(short, long)]
        udid: Vec<String>,
        #[arg(long)]
        tous: bool,
    },
    /// Tue sur l'iPhone les processus qui s'appellent exactement NOM (débogage)
    Tuer {
        #[arg(short, long)]
        udid: String,
        nom: String,
    },
    /// Proxy 4G d'un iPhone (SOCKS5 et HTTP) : le trafic sort par sa puce cellulaire ; Ctrl+C pour finir
    Proxy {
        #[arg(short, long)]
        udid: String,
        #[arg(long, default_value_t = 9801)]
        port: u16,
        /// Adresse d'écoute ; hors de 127.0.0.1, un accès est exigé
        #[arg(long, default_value = "127.0.0.1")]
        ecoute: std::net::IpAddr,
        /// Fichier « utilisateur:motdepasse » ; sans lui, pas de mot de passe
        #[arg(long)]
        acces: Option<std::path::PathBuf>,
    },
    /// Tunnel d'un iPhone : tout son trafic sort par un proxy HTTP, sinon rien ne sort
    Tunnel {
        #[arg(short, long)]
        udid: String,
        /// Fichier JSON {"proxy": {"hote", "port", "utilisateur", "mdp"}, "jeton"} ; le jeton y est ajouté au premier « poser »
        #[arg(long, global = true, default_value = "")]
        config: String,
        #[command(subcommand)]
        action: ActionTunnel,
    },
    /// Fiche de l'iPhone : iOS, stockage, batterie, Wi-Fi, opérateur
    Infos {
        #[command(flatten)]
        cible: Cible,
        /// Sortie JSON
        #[arg(long)]
        json: bool,
    },
    /// Journal système en direct (filtre facultatif, sans tenir compte de la casse) ; Ctrl+C pour finir
    Journal {
        #[command(flatten)]
        cible: Cible,
        filtre: Option<String>,
    },
    /// Rapports de plantage des apps et du système : liste, ou copie avec --vers (rien n'est effacé sur l'iPhone)
    Plantages {
        #[command(flatten)]
        cible: Cible,
        /// Garde les rapports dont le nom contient ce texte
        filtre: Option<String>,
        /// Dossier où copier les rapports
        #[arg(long, value_name = "DOSSIER")]
        vers: Option<PathBuf>,
    },
    /// Apps : liste, installer, desinstaller, fermer
    Apps {
        #[command(flatten)]
        cible: Cible,
        /// Sortie JSON (liste)
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: Option<ActionApps>,
    },
    /// Fichiers de l'iPhone : liste, envoyer, recuperer, supprimer (AFC ; --vers BUNDLE : dossier d'une app)
    Fichiers {
        #[command(flatten)]
        cible: Cible,
        /// App dont on ouvre le dossier (sinon l'espace média partagé)
        #[arg(long, global = true, value_name = "BUNDLE")]
        vers: Option<String>,
        #[command(subcommand)]
        action: ActionFichiers,
    },
    /// Ce qui a été fait sur l'iPhone, par jour et par rôle (noté par les sessions)
    Activite {
        #[command(flatten)]
        cible: Cible,
    },
    /// Les éléments affichés, lus par WDA d'une session en cours ; le filtre garde les lignes qui le contiennent
    Arbre {
        #[command(flatten)]
        cible: Cible,
        filtre: Option<String>,
        /// Profondeur de l'arbre : au-delà de 8, la lecture devient très lente
        #[arg(long, default_value_t = 8)]
        profondeur: u32,
    },
    /// Enregistre la vidéo d'une session en cours en MP4 (ffmpeg, flux recopié sans réencodage)
    Enregistrer {
        #[command(flatten)]
        cible: Cible,
        /// Fichier .mp4 (avec --brut : flux H.264/HEVC en Annex B, .h264)
        fichier: PathBuf,
        /// S'arrêter au bout de ce temps (sinon Ctrl+C)
        #[arg(long, value_name = "SECONDES")]
        duree: Option<u64>,
        /// Sans ffmpeg : écrire le flux vidéo tel quel (Annex B)
        #[arg(long)]
        brut: bool,
    },
    /// Relance la prise USB de l'iPhone, comme un débranchement-rebranchement (droits administrateur)
    RelancerUsb {
        #[arg(short, long)]
        udid: Option<String>,
        /// Dire seulement ce qui serait fait
        #[arg(long)]
        a_sec: bool,
    },
}

/// L'iPhone branché visé par -u, ou le seul branché.
async fn iphone(udid: Option<&str>) -> Result<scx_device::Iphone> {
    let iphones = scx_device::lister().await?;
    match udid {
        Some(u) => iphones.into_iter().find(|i| i.udid == u).ok_or_else(|| anyhow!("{u} n'est pas branché")),
        None if iphones.len() == 1 => Ok(iphones.into_iter().next().unwrap()),
        None if iphones.is_empty() => bail!("aucun iPhone branché"),
        None => bail!("plusieurs iPhones branchés : choisis avec -u (liste : scx liste)"),
    }
}

/// La session en cours visée par --session ou --ferme, s'il y en a une.
fn session(cible: &Cible) -> Result<Option<distant::Session>> {
    let (base, jeton) = match (&cible.session, &cible.ferme) {
        (Some(a), _) => distant::analyser_adresse(a)?,
        (None, Some(f)) => {
            let udid = cible.udid.as_deref().ok_or_else(|| anyhow!("--ferme : donne l'iPhone avec -u"))?;
            distant::depuis_ferme(&scx_ferme::chemin(f), udid)?
        }
        (None, None) => return Ok(None),
    };
    Ok(Some(distant::Session::nouvelle(base, jeton)?))
}

fn sans_session(cible: &Cible, quoi: &str) -> Result<()> {
    if cible.session.is_some() || cible.ferme.is_some() {
        bail!("{quoi} : seulement par l'USB, sur la machine où l'iPhone est branché (pas par une session)");
    }
    Ok(())
}

async fn superviser(commande: Commande) -> Result<()> {
    match commande {
        Commande::Infos { cible, json } => {
            let reponse = match session(&cible)? {
                Some(s) => s.get("/infos").await?,
                None => scx_session::outils::infos(&*iphone(cible.udid.as_deref()).await?.provider()).await?,
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&reponse["infos"])?);
            } else {
                for l in supervision::lignes_infos(&reponse) {
                    println!("{l}");
                }
            }
        }
        Commande::Journal { cible, filtre } => {
            sans_session(&cible, "journal")?;
            supervision::journal(&*iphone(cible.udid.as_deref()).await?.provider(), filtre.as_deref()).await?;
        }
        Commande::Plantages { cible, filtre, vers } => {
            sans_session(&cible, "plantages")?;
            plantages::plantages(&*iphone(cible.udid.as_deref()).await?.provider(), filtre.as_deref(), vers.as_deref()).await?;
        }
        Commande::Apps { cible, json, action } => {
            let action = action.unwrap_or(ActionApps::Liste);
            if let Some(s) = session(&cible)? {
                match action {
                    ActionApps::Liste => {
                        let apps = &s.post("/outil", &json!({"op": "apps"})).await?["apps"];
                        afficher_apps(apps, json)?;
                    }
                    ActionApps::Fermer { bundle } => {
                        let r = s.post("/outil", &json!({"op": "fermer_app", "bundle": bundle})).await?;
                        println!("{}", r["message"].as_str().unwrap_or("Fait"));
                    }
                    _ => bail!("installer, desinstaller : seulement par l'USB, sur la machine où l'iPhone est branché"),
                }
                return Ok(());
            }
            let telephone = iphone(cible.udid.as_deref()).await?;
            let provider = telephone.provider();
            match action {
                ActionApps::Liste => afficher_apps(&scx_session::outils::apps(&*provider).await?, json)?,
                ActionApps::Installer { ipa } => {
                    supervision::installer(&*provider, &ipa).await?;
                    println!("Installé : {}", ipa.display());
                }
                ActionApps::Desinstaller { bundle } => {
                    if bundle == scx_device::vpn::APP_TUNNEL {
                        telephone.tunnel_remplacable().await?;
                    }
                    supervision::desinstaller(&*provider, &bundle).await?;
                    println!("Désinstallé : {bundle}");
                }
                ActionApps::Fermer { bundle } => match scx_session::outils::fermer_app(&*provider, &bundle).await? {
                    0 => println!("{bundle} n'était pas ouverte"),
                    n => println!("Fermé : {bundle} ({n} processus)"),
                },
            }
        }
        Commande::Fichiers { cible, vers, action } => {
            sans_session(&cible, "fichiers")?;
            let provider = iphone(cible.udid.as_deref()).await?.provider();
            let mut afc = supervision::dossier(&*provider, vers.as_deref()).await?;
            match action {
                ActionFichiers::Liste { dossier } => {
                    for e in supervision::lister(&mut afc, dossier.as_deref(), vers.as_deref()).await? {
                        println!("{}", supervision::ligne_entree(&e));
                    }
                }
                ActionFichiers::Envoyer { fichiers, dossier } => {
                    let ou = vers.as_deref().map(|b| format!("dans {b}")).unwrap_or("sur l'iPhone".into());
                    for f in fichiers {
                        let chemin = supervision::envoyer(&mut afc, &f, vers.as_deref(), dossier.as_deref()).await?;
                        println!("Déposé {ou} : {chemin}");
                    }
                }
                ActionFichiers::Recuperer { chemin, sortie } => {
                    let (local, octets) = supervision::recuperer(&mut afc, &chemin, sortie.as_deref()).await?;
                    println!("Récupéré : {} ({octets} octets)", local.display());
                }
                ActionFichiers::Supprimer { chemin } => {
                    afc.remove(chemin.clone()).await.with_context(|| format!("{chemin} : suppression refusée"))?;
                    println!("Supprimé : {chemin}");
                }
            }
        }
        Commande::Activite { cible } => {
            let jours = match session(&cible)? {
                Some(s) => s.get("/activite").await?,
                None => {
                    let udid = match cible.udid {
                        Some(u) => u,
                        None => iphone(None).await?.udid,
                    };
                    supervision::lire_activite(&udid)
                }
            };
            for l in supervision::lignes_activite(&jours) {
                println!("{l}");
            }
        }
        Commande::Arbre { cible, filtre, profondeur } => {
            let s = session(&cible)?.ok_or_else(|| {
                anyhow!("arbre : il faut une session en cours (--session ADRESSE, ou --ferme FERME.json -u UDID)")
            })?;
            let r = s.get(&format!("/arbre?profondeur={profondeur}")).await?;
            let filtre = filtre.map(|f| f.to_lowercase());
            for ligne in r["lignes"].as_array().or(r["arbre"].as_array()).into_iter().flatten() {
                let ligne = ligne.as_str().map(str::to_owned).unwrap_or_else(|| ligne.to_string());
                if supervision::garder_ligne(&ligne, filtre.as_deref()) {
                    println!("{ligne}");
                }
            }
        }
        Commande::Enregistrer { cible, fichier, duree, brut } => {
            let s = session(&cible)?.ok_or_else(|| {
                anyhow!("enregistrer : il faut une session en cours (--session ADRESSE, ou --ferme FERME.json -u UDID)")
            })?;
            enregistrement::enregistrer(&s, fichier, duree, brut).await?;
        }
        Commande::RelancerUsb { udid, a_sec } => {
            let udid = match udid {
                Some(u) => u,
                None => iphone(None).await?.udid,
            };
            println!("{}", usb::relancer(&udid, a_sec)?);
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn afficher_apps(apps: &serde_json::Value, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(apps)?);
    } else {
        for l in supervision::lignes_apps(apps) {
            println!("{l}");
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    scx_device::systeme::preparer();
    // un plantage laisse une ligne datée dans le journal de la ferme ou de la session, pas seulement un arrêt muet
    let avant = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        eprintln!("[{}] PLANTAGE de scx {} : {p}", chrono::Local::now().format("%F %T"), env!("CARGO_PKG_VERSION"));
        avant(p);
    }));
    // Windows ne donne que 1 Mo de pile au premier fil : trop peu pour les échanges avec un iPhone
    let travail = || tokio::runtime::Builder::new_multi_thread().thread_stack_size(8 << 20).enable_all().build()?.block_on(executer());
    let fil = std::thread::Builder::new().name("main".into()).stack_size(16 << 20).spawn(travail)?;
    fil.join().unwrap_or_else(|_| std::process::exit(101))
}

async fn executer() -> Result<()> {
    // SCX_LOG=debug (ou idevice=debug) pour voir ce que fait la bibliothèque ; rien par défaut.
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("SCX_LOG").unwrap_or_else(|_| "off".into()))
        .with_writer(std::io::stderr)
        .init();
    match Options::parse().commande {
        c @ (Commande::Infos { .. }
        | Commande::Journal { .. }
        | Commande::Plantages { .. }
        | Commande::Apps { .. }
        | Commande::Fichiers { .. }
        | Commande::Activite { .. }
        | Commande::Arbre { .. }
        | Commande::Enregistrer { .. }
        | Commande::RelancerUsb { .. }) => superviser(c).await?,
        Commande::Liste => {
            for i in scx_device::lister().await? {
                println!("{}  {}", i.udid, i.connexion);
            }
        }
        Commande::Diag { udid, tous, json } => {
            if udid.is_empty() && !tous {
                bail!("donne -u UDID, ou --tous");
            }
            let iphones: Vec<_> =
                scx_device::lister().await?.into_iter().filter(|i| tous || udid.contains(&i.udid)).collect();
            if iphones.is_empty() {
                bail!("aucun de ces iPhones n'est branché");
            }
            let mut tout = serde_json::Map::new();
            for iphone in &iphones {
                let debut = Instant::now();
                let etapes = scx_device::diagnostic(iphone).await;
                if json {
                    tout.insert(iphone.udid.clone(), serde_json::to_value(&etapes)?);
                    continue;
                }
                println!("\n{}  ({} ms)", iphone.udid, debut.elapsed().as_millis());
                for e in etapes {
                    println!("  {} {:<18} {:>6} ms  {}", if e.ok { "✓" } else { "✗" }, e.nom, e.ms, e.detail);
                }
            }
            if json {
                println!("{}", serde_json::Value::Object(tout));
            }
        }
        Commande::Apple { action } => apple(action).await?,
        Commande::Tunnel { udid, config, action } => tunnel(&udid, &config, action).await?,
        Commande::Session(o) => scx_session::lancer(o).await?,
        Commande::WdaGarde { udid, bundle } => scx_session::garde::garder(&udid, &bundle).await?,
        Commande::Ferme { config, port, ecoute, jeton, python, script, images, ipa_wda } => {
            let reglages = scx_ferme::Reglages {
                config: scx_ferme::chemin(&config),
                python: scx_ferme::chemin(&python),
                script: scx_ferme::chemin(&script),
                images: scx_ferme::chemin(&images),
                ipa_wda: scx_ferme::chemin(&ipa_wda),
                ecoute_api: ecoute,
                port_api: port,
                jeton_api: jeton,
            };
            scx_ferme::verifier(&reglages)?;
            scx_ferme::Chef::nouveau(reglages)?.servir().await?;
        }
        Commande::FermeService { config, options } => {
            let programme = std::env::current_exe()?;
            let config = scx_ferme::chemin(&config);
            tokio::task::spawn_blocking(move || service::tenir(&programme, &config, &options)).await??;
        }
        Commande::Image { udid, dossier } => {
            let Some(iphone) = scx_device::lister().await?.into_iter().find(|i| i.udid == udid) else {
                bail!("{udid} n'est pas branché");
            };
            let dossier = match dossier.strip_prefix("~/") {
                Some(reste) => std::path::PathBuf::from(std::env::var("HOME")?).join(reste),
                None => dossier.into(),
            };
            let debut = Instant::now();
            let monte = iphone.monter_image(&dossier).await?;
            println!("{} en {} ms", if monte { "image montée" } else { "déjà montée" }, debut.elapsed().as_millis());
        }
        Commande::Registre { udid } => {
            let Some(iphone) = scx_device::lister().await?.into_iter().find(|i| i.udid == udid) else {
                bail!("{udid} n'est pas branché");
            };
            for (cle, valeur) in iphone.registre_batterie().await? {
                let v = format!("{valeur:?}");
                println!("{cle:<36} {v}");
            }
        }
        Commande::Jumeler { udid, tous } => {
            let iphones: Vec<_> =
                scx_device::lister().await?.into_iter().filter(|i| tous || udid.contains(&i.udid)).collect();
            let mut taches = Vec::new();
            for iphone in iphones {
                taches.push(tokio::spawn(async move {
                    if iphone.dossier_jumelage().await && iphone.infos().await.is_ok() {
                        println!("{} : déjà jumelé", iphone.udid);
                        return;
                    }
                    println!("{} : touche « Se fier » sur l'iPhone", iphone.udid);
                    let u = iphone.udid.clone();
                    match tokio::time::timeout(Duration::from_secs(600), iphone.jumeler(|m| println!("{u} : {m}"))).await {
                        Ok(Ok(())) => println!("{} : jumelé", iphone.udid),
                        Ok(Err(e)) => println!("{} : échec : {e:#}", iphone.udid),
                        Err(_) => println!("{} : « Se fier » pas touché en 10 min", iphone.udid),
                    }
                }));
            }
            for t in taches {
                let _ = t.await;
            }
        }
        Commande::Proxy { udid, port, ecoute, acces } => {
            let Some(iphone) = scx_device::lister().await?.into_iter().find(|i| i.udid == udid) else {
                bail!("{udid} n'est pas branché");
            };
            let acces = match acces {
                Some(f) => {
                    let t = std::fs::read_to_string(&f).with_context(|| f.display().to_string())?;
                    let (u, m) = t.trim().split_once(':').context("le fichier d'accès doit contenir utilisateur:motdepasse")?;
                    Some(scx_device::mandataire::Acces { utilisateur: u.into(), mdp: m.into() })
                }
                None if !ecoute.is_loopback() => bail!("--acces est obligatoire quand le proxy écoute hors de cette machine"),
                None => None,
            };
            let prise = tokio::net::TcpListener::bind((ecoute, port)).await.with_context(|| format!("port {port}"))?;
            println!("Proxy 4G sur {ecoute}:{port} (SOCKS5 et HTTP)");
            let relais = scx_device::mandataire::Relais::nouveau(iphone.udid);
            scx_device::mandataire::servir(prise, relais.into(), acces, Default::default()).await;
        }
        Commande::Tuer { udid, nom } => {
            let Some(iphone) = scx_device::lister().await?.into_iter().find(|i| i.udid == udid) else {
                bail!("{udid} n'est pas branché");
            };
            println!("WDA vivant avant : {}", iphone.wda_vivant().await);
            let debut = Instant::now();
            println!("tués : {:?}", iphone.tuer(&nom).await?);
            let mut vivant = true;
            while vivant && debut.elapsed() < Duration::from_secs(10) {
                vivant = iphone.wda_vivant().await;
                if vivant {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
            println!("WDA vivant après : {vivant} ({} ms)", debut.elapsed().as_millis());
        }
        Commande::Wda { udid, bundle, garder, froid, fermer } => {
            let Some(iphone) = scx_device::lister().await?.into_iter().find(|i| i.udid == udid) else {
                bail!("{udid} n'est pas branché");
            };
            if froid && iphone.wda_vivant().await {
                println!("WDA tournait : fermeture {}", if iphone.arreter_wda().await { "faite" } else { "ratée" });
            }
            let debut = Instant::now();
            let wda = iphone.lancer_wda(&bundle, Duration::from_secs(90)).await?;
            println!("WDA prêt en {} ms : {}", debut.elapsed().as_millis(), wda.wda_url());
            println!("statut : {}", wda.status());
            tokio::time::sleep(Duration::from_secs(garder)).await;
            wda.abort();
            if fermer {
                println!("WDA fermé sur l'iPhone : {}", iphone.arreter_wda().await);
            } else {
                println!("WDA laissé en veille sur l'iPhone");
            }
        }
    }
    Ok(())
}

fn date_courte(iso: &str) -> String {
    iso.get(..16).unwrap_or(iso).replace('T', " ")
}

async fn tunnel(udid: &str, config: &str, action: ActionTunnel) -> Result<()> {
    let i = iphone(Some(udid)).await?;
    if let ActionTunnel::Installer { ipa } = &action {
        let t0 = std::time::Instant::now();
        i.installer_tunnel(ipa, |p| println!("{:>5.1} s  {p} %", t0.elapsed().as_secs_f32())).await?;
        println!("installée : version {}", i.version_tunnel().await?.unwrap_or_default());
        return Ok(());
    }
    if let ActionTunnel::Etape = action {
        match i.etape_tunnel().await? {
            Some((e, erreur)) => println!("{e} {erreur}"),
            None => println!("commande pas encore lue par l'app"),
        }
        return Ok(());
    }
    let fichier = scx_ferme::chemin(config);
    let mut c: serde_json::Value = match std::fs::read(&fichier) {
        Ok(o) => serde_json::from_slice(&o).context("--config illisible")?,
        Err(_) if matches!(action, ActionTunnel::Etat | ActionTunnel::Retirer) => serde_json::Value::Null,
        Err(e) => return Err(e).context("--config"),
    };
    let proxy = c["proxy"].clone();
    if matches!(action, ActionTunnel::Poser | ActionTunnel::Changer) {
        scx_device::vpn::proxy_valide(&proxy).map_err(|e| anyhow!("{e}"))?;
    }
    let jeton = c["jeton"].as_str().unwrap_or_default().to_owned();
    let etat = match action {
        ActionTunnel::Poser => {
            let jeton = if jeton.is_empty() { scx_ferme::jeton_aleatoire() } else { jeton };
            c["jeton"] = jeton.clone().into();
            std::fs::write(&fichier, serde_json::to_vec_pretty(&c)?)?;
            i.regler_tunnel(&jeton, Some(&proxy)).await?;
            println!("proxy donné, app ouverte à l'écran");
            return Ok(());
        }
        ActionTunnel::Retirer => {
            i.regler_tunnel("", None).await?;
            println!("retrait demandé, app ouverte à l'écran");
            return Ok(());
        }
        ActionTunnel::Relancer => {
            i.relancer_tunnel(&jeton).await?;
            i.commander_tunnel(&jeton, "verifier", None).await?
        }
        ActionTunnel::Changer => i.commander_tunnel(&jeton, "proxy", Some(&proxy)).await?,
        ActionTunnel::Verifier => i.commander_tunnel(&jeton, "verifier", None).await?,
        _ => {
            println!("version installée : {}", i.version_tunnel().await?.unwrap_or_else(|| "aucune".into()));
            i.commander_tunnel(&jeton, "etat", None).await?
        }
    };
    println!("{}", serde_json::to_string_pretty(&etat)?);
    Ok(())
}

async fn apple(action: ActionApple) -> Result<()> {
    use scx_apple::{Apple, Config, LIMITE_IPHONES};
    if let ActionApple::Configurer { cle, id, emetteur } = action {
        let fichier = scx_ferme::chemin(&cle);
        let id = match id {
            Some(i) => i,
            None => fichier
                .file_stem()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix("AuthKey_"))
                .map(str::to_owned)
                .ok_or_else(|| anyhow!("identifiant de clé introuvable dans le nom : donne --id"))?,
        };
        let config = Config { cle_id: id, emetteur, fichier_cle: fichier };
        let apple = Apple::nouveau(config.clone())?;
        let n = apple.appareils().await?.len();
        config.ecrire()?;
        println!("Clé acceptée par Apple ({n} appareils inscrits). Réglage enregistré dans {}", Config::chemin().display());
        return Ok(());
    }
    if let ActionApple::SignerWda { ipa, sortie } = &action {
        let dossier = scx_apple::dossier_signature();
        let identite = scx_signature::Identite::charger(&dossier)?;
        let profil = std::fs::read(dossier.join("wda.mobileprovision")).context("pas de profil : « scx apple profil »")?;
        let debut = Instant::now();
        let s = scx_signature::signer_ipa(&scx_ferme::chemin(ipa), &scx_ferme::chemin(sortie), &identite, &profil)?;
        println!("WDA signé en {} ms : {} (équipe {}, {} iPhones dans le profil)", debut.elapsed().as_millis(),
            s.identifiant, s.equipe, s.iphones);
        return Ok(());
    }
    if let ActionApple::SignerTunnel { ipa, sortie } = &action {
        let s = scx_signature::signer_tunnel(&scx_ferme::chemin(ipa), &scx_ferme::chemin(sortie), &scx_apple::dossier_signature())?;
        println!("tunnel signé : {} (équipe {}, {} iPhones)", s.identifiant, s.equipe, s.iphones);
        return Ok(());
    }
    let apple = Apple::depuis_config()?;
    match action {
        ActionApple::Configurer { .. } | ActionApple::SignerWda { .. } | ActionApple::SignerTunnel { .. } => unreachable!(),
        ActionApple::Tunnel => {
            let n = apple.refaire_profils_tunnel().await?;
            println!("tunnel prêt chez Apple : 2 identifiants, 2 profils, {n} iPhones");
        }
        ActionApple::Menage { supprimer, avant } => {
            let (profils, certificats) = apple.perimes(avant.as_deref()).await?;
            if profils.is_empty() && certificats.is_empty() {
                println!("Rien de périmé sur le compte.");
            }
            for p in &profils {
                println!("profil     {:<9} expire {}  {}", p.etat, date_courte(&p.expire), p.nom);
            }
            for c in &certificats {
                println!("certificat {:<9} expire {}  {}", c.type_, date_courte(&c.expire), c.nom);
            }
            if supprimer {
                for p in &profils {
                    apple.supprimer_profil(&p.id).await.with_context(|| format!("profil {}", p.nom))?;
                }
                for c in &certificats {
                    apple.revoquer_certificat(&c.id).await.with_context(|| format!("certificat {}", c.nom))?;
                }
                println!("Supprimés : {} profil(s), {} certificat(s).", profils.len(), certificats.len());
            } else if !profils.is_empty() || !certificats.is_empty() {
                println!("(rien supprimé : relance avec --supprimer)");
            }
        }
        ActionApple::Etat => {
            let appareils = apple.appareils().await?;
            let actifs = appareils.iter().filter(|a| a.etat == "ENABLED").count();
            println!("Clé valide. iPhones inscrits : {} / {LIMITE_IPHONES} ({actifs} actifs)", appareils.len());
            for a in appareils.iter().filter(|a| a.etat != "ENABLED") {
                println!("  {:<10} {}  {}  ajouté {}", a.etat, a.udid, a.nom, date_courte(&a.ajoute));
            }
            for c in apple.certificats().await? {
                println!("Certificat {} · {} · expire {}", c.type_, c.nom, date_courte(&c.expire));
            }
            for p in apple.profils().await? {
                println!("Profil « {} » · {} · expire {}", p.nom, p.etat, date_courte(&p.expire));
            }
        }
        ActionApple::Iphone { udid } => match apple.appareil(&udid).await? {
            Some(a) => println!("{} · {} · {} · ajouté {}", a.udid, a.nom, a.etat, date_courte(&a.ajoute)),
            None => println!("{udid} n'est pas inscrit au compte"),
        },
        ActionApple::Inscrire { udid, nom } => {
            let a = apple.inscrire(&udid, &nom).await?;
            println!("{} · {} · {}", a.udid, a.nom, a.etat);
        }
        ActionApple::Certificat => {
            let c = apple.creer_certificat().await?;
            println!("Certificat créé : {} · expire {} · clé dans {}", c.nom, date_courte(&c.expire),
                scx_apple::dossier_signature().display());
        }
        ActionApple::Profil => {
            let (p, n) = apple.refaire_profil_wda().await?;
            println!("Profil « {} » : {} iPhones · {} · expire {}", p.nom, n, p.etat, date_courte(&p.expire));
        }
        ActionApple::Suivre { udid, pas } => {
            let debut = Instant::now();
            let mut dernier = String::new();
            loop {
                let etat = match apple.appareil(&udid).await {
                    Ok(Some(a)) => a.etat,
                    Ok(None) => "pas inscrit".into(),
                    Err(e) => format!("erreur : {e:#}"),
                };
                let minutes = debut.elapsed().as_secs() / 60;
                if etat != dernier {
                    println!("[{minutes} min] {udid} : {etat}");
                    dernier = etat.clone();
                }
                if etat == "ENABLED" {
                    println!("Apple l'a activé : il peut être signé.");
                    break;
                }
                tokio::time::sleep(Duration::from_secs(pas)).await;
            }
        }
    }
    Ok(())
}
