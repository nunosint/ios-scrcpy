//! Parler aux iPhones branchés en USB, sans programme extérieur : ni go-ios, ni pymobiledevice3, ni idevicepair.
//! Tout passe par usbmuxd (celui du système) et la bibliothèque `idevice`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use idevice::{IdeviceError, IdeviceService, RsdService};
use idevice::provider::{IdeviceProvider, RsdProvider};
use idevice::services::amfi::AmfiClient;
use idevice::services::core_device::AppServiceClient;
use idevice::services::core_device_proxy::CoreDeviceProxy;
use idevice::services::diagnostics_relay::DiagnosticsRelayClient;
use idevice::services::dvt::device_info::DeviceInfoClient;
use idevice::services::dvt::message::AuxValue;
use idevice::services::dvt::remote_server::RemoteServerClient;
use idevice::services::dvt::xctest::{TestConfig, WdaBridgedRunHandle, XCUITestService};
use idevice::services::installation_proxy::InstallationProxyClient;
use idevice::services::lockdown::LockdownClient;
use idevice::services::mobile_image_mounter::ImageMounter;
use idevice::services::rsd::RsdHandshake;
use idevice::usbmuxd::{UsbmuxdAddr, UsbmuxdConnection};
use serde::Serialize;

pub mod mandataire;
pub mod vpn;
pub mod systeme;

/// L'app ios-scrcpy de l'iPhone : l'app mère (état, proxy 4G), qui porte aussi WDA quand la ferme en a besoin.
pub const APP_IPHONE: &str = "com.nunosint.iphonecontrol.wda.xctrunner";

/// Un iPhone vu par usbmuxd.
#[derive(Clone)]
pub struct Iphone {
    pub udid: String,
    pub connexion: String,
    /// Numéro donné par usbmuxd à chaque branchement : il change si l'iPhone a été débranché, même 2 s.
    pub id_usb: u32,
    provider: Arc<dyn IdeviceProvider>,
}

/// Les iPhones branchés (USB seulement : le Wi-Fi n'est pas fiable pour une ferme).
pub async fn lister() -> Result<Vec<Iphone>> {
    // USBMUXD_SOCKET_ADDRESS (convention de libimobiledevice) : les iPhones d'une autre machine, à travers un tunnel SSH
    let adresse = UsbmuxdAddr::from_env_var().unwrap_or_default();
    let mut usbmuxd = adresse.connect(0).await.context("usbmuxd ne répond pas")?;
    let mut liste: Vec<Iphone> = usbmuxd
        .get_devices()
        .await
        .context("liste usbmuxd")?
        .into_iter()
        .filter(|d| format!("{:?}", d.connection_type).starts_with("Usb"))
        .map(|d| Iphone {
            udid: d.udid.clone(),
            connexion: format!("{:?}", d.connection_type),
            id_usb: d.device_id,
            provider: Arc::new(d.to_provider(adresse.clone(), "scx")),
        })
        .collect();
    liste.sort_by(|a, b| a.udid.cmp(&b.udid));
    liste.dedup_by(|a, b| a.udid == b.udid);
    Ok(liste)
}

pub mod details;
pub mod usb;

#[derive(Debug, Default, Serialize)]
pub struct Infos {
    pub nom: String,
    pub modele: String,
    pub ios: String,
    /// couleur, puce, stockage, région… (vide pour ce qu'iOS ne dit pas)
    pub details: details::Details,
}

#[derive(Debug, Default, Serialize)]
pub struct Batterie {
    pub pourcent: Option<i64>,
    /// Capacité restante par rapport à la capacité d'origine (ce que Réglages appelle « Capacité maximale »)
    pub sante: Option<i64>,
    pub temperature: Option<f64>,
    pub cycles: Option<i64>,
    pub en_charge: Option<bool>,
}

fn texte(v: plist::Value) -> String {
    match v {
        plist::Value::String(s) => s,
        plist::Value::Integer(i) => i.as_signed().map(|n| n.to_string()).or(i.as_unsigned().map(|n| n.to_string())).unwrap_or_default(),
        _ => String::new(),
    }
}


/// Fichiers de l'image développeur (personnalisée, iOS 17+) attendus dans son dossier
pub const FICHIERS_IMAGE: [&str; 3] = ["Image.dmg", "Image.trustcache", "BuildManifest.plist"];
/// Début du message quand ces fichiers manquent sur la machine (repris par la ferme et l'app)
pub const IMAGE_ABSENTE: &str = "image développeur absente de cette machine : sans elle ni vidéo CoreDevice, ni doigt, ni WDA ; elle est livrée avec l'app ios-scrcpy (mets-la à jour) et avec Xcode";

/// Les trois fichiers de l'image développeur sont-ils dans ce dossier ?
pub fn image_presente(dossier: &std::path::Path) -> bool {
    FICHIERS_IMAGE.iter().all(|f| dossier.join(f).metadata().map(|m| m.len() > 0).unwrap_or(false))
}

impl Iphone {
    pub fn provider(&self) -> Arc<dyn IdeviceProvider> {
        self.provider.clone()
    }

    /// Un dossier de jumelage existe chez usbmuxd (ce qui ne dit pas encore que l'iPhone l'accepte).
    pub async fn dossier_jumelage(&self) -> bool {
        match UsbmuxdConnection::default().await {
            Ok(mut u) => u.get_pair_record(&self.udid).await.is_ok(),
            Err(_) => false,
        }
    }

    /// « Se fier » : demande le jumelage à l'iPhone et attend que la personne touche le bouton (et tape son code).
    /// Le dossier de jumelage est rangé chez usbmuxd, comme le ferait idevicepair : go-ios et ios-scrcpy le voient.
    pub async fn jumeler(&self, annoncer: impl Fn(&str)) -> Result<()> {
        let mut usbmuxd = UsbmuxdConnection::default().await?;
        let buid = usbmuxd.get_buid().await?;
        let hote = identifiant_hote();
        let mut dernier = String::new();
        loop {
            // jumelé entre-temps par un autre (macOS lui-même, le Finder) : son dossier suffit
            if self.dossier_jumelage().await && self.infos().await.is_ok() {
                return Ok(());
            }
            let mut lockdown = LockdownClient::connect(&*self.provider).await?;
            let message = match lockdown.pair(hote.clone(), buid.clone(), Some("scx")).await {
                Ok(fichier) => {
                    usbmuxd.save_pair_record(&self.udid, fichier.serialize()?).await?;
                    return Ok(());
                }
                Err(IdeviceError::PasswordProtected) => "déverrouille l'iPhone : « Se fier » n'apparaît que déverrouillé",
                // iOS garde ce refus pour cet ordinateur : il ne repose la question qu'au prochain branchement
                Err(IdeviceError::UserDeniedPairing) => "« Ne pas se fier » touché : la question est reposée toute seule dans 10 s",
                Err(e) => return Err(e.into()),
            };
            if message != dernier {
                annoncer(message);
                dernier = message.to_owned();
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    /// Nom, modèle, version d'iOS : demande une session lockdown, donc un iPhone qui nous fait confiance.
    pub async fn infos(&self) -> Result<Infos> {
        let mut lockdown = LockdownClient::connect(&*self.provider).await?;
        lockdown.start_session(&self.provider.get_pairing_file().await?).await?;
        let mut lire = async |cle: &str| lockdown.get_value(Some(cle), None).await.map(texte).unwrap_or_default();
        let (nom, modele, ios) = (lire("DeviceName").await, lire("ProductType").await, lire("ProductVersion").await);
        let (boitier, avant, numero, region, serie) =
            (lire("DeviceEnclosureColor").await, lire("DeviceColor").await, lire("ModelNumber").await, lire("RegionInfo").await, lire("SerialNumber").await);
        let disque = lockdown
            .get_value(Some("TotalDiskCapacity"), Some("com.apple.disk_usage"))
            .await
            .ok()
            .and_then(|v| v.as_unsigned_integer().or(v.as_signed_integer().map(|n| n as u64)));
        let details = details::decrire(&details::Brut {
            modele: &modele,
            udid: &self.udid,
            couleur_boitier: &boitier,
            couleur_avant: &avant,
            numero_modele: &numero,
            region: &region,
            serie: &serie,
            disque_octets: disque,
        });
        Ok(Infos { nom, modele, ios, details })
    }

    /// Avant « Se fier » : ce qu'iOS dit sans jumelage (modèle, version, parfois la couleur).
    pub async fn infos_sans_confiance(&self) -> Result<Infos> {
        let mut lockdown = LockdownClient::connect(&*self.provider).await?;
        let mut lire = async |cle: &str| lockdown.get_value(Some(cle), None).await.map(texte).unwrap_or_default();
        let (nom, modele, ios) = (lire("DeviceName").await, lire("ProductType").await, lire("ProductVersion").await);
        let (boitier, avant) = (lire("DeviceEnclosureColor").await, lire("DeviceColor").await);
        let details = details::decrire(&details::Brut {
            modele: &modele,
            udid: &self.udid,
            couleur_boitier: &boitier,
            couleur_avant: &avant,
            numero_modele: "",
            region: "",
            serie: "",
            disque_octets: None,
        });
        Ok(Infos { nom, modele, ios, details })
    }

    pub async fn mode_developpeur(&self) -> Result<bool> {
        Ok(AmfiClient::connect(&*self.provider).await?.get_developer_mode_status().await?)
    }

    /// Active le mode développeur à distance : l'iPhone redémarre. iOS le refuse si l'iPhone a un code.
    pub async fn activer_mode_developpeur(&self) -> Result<()> {
        Ok(AmfiClient::connect(&*self.provider).await?.enable_developer_mode().await?)
    }

    /// Après le redémarrage : affiche la demande « Activer le mode développeur ? » sur l'iPhone.
    pub async fn accepter_mode_developpeur(&self) -> Result<()> {
        Ok(AmfiClient::connect(&*self.provider).await?.accept_developer_mode().await?)
    }

    /// Fait apparaître « Mode développeur » dans Réglages (caché tant qu'aucun outil ne l'a demandé).
    pub async fn reveler_mode_developpeur(&self) -> Result<()> {
        Ok(AmfiClient::connect(&*self.provider).await?.reveal_developer_mode_option_in_ui().await?)
    }

    /// Nombre d'images montées (l'image développeur en fait partie quand elle est là).
    pub async fn images_montees(&self) -> Result<usize> {
        Ok(ImageMounter::connect(&*self.provider).await?.copy_devices().await?.len())
    }

    /// Monte l'image développeur personnalisée (iOS 17+) si aucune ne l'est : signature demandée à Apple (TSS)
    /// pour cet iPhone, comme Xcode. Les fichiers viennent de `dossier` (Image.dmg, Image.trustcache,
    /// BuildManifest.plist). Renvoie false si elle était déjà montée.
    pub async fn monter_image(&self, dossier: &std::path::Path) -> Result<bool> {
        if self.images_montees().await? > 0 {
            return Ok(false);
        }
        if !image_presente(dossier) {
            bail!("{IMAGE_ABSENTE} ({})", dossier.display());
        }
        let lire = |nom: &str| std::fs::read(dossier.join(nom)).with_context(|| format!("{} illisible", dossier.join(nom).display()));
        let (image, confiance, manifeste) = (lire("Image.dmg")?, lire("Image.trustcache")?, lire("BuildManifest.plist")?);
        let mut lockdown = LockdownClient::connect(&*self.provider).await?;
        lockdown.start_session(&self.provider.get_pairing_file().await?).await?;
        let puce = lockdown
            .get_value(Some("UniqueChipID"), None)
            .await?
            .as_unsigned_integer()
            .ok_or_else(|| anyhow!("UniqueChipID absent"))?;
        let mut monteur = ImageMounter::connect(&*self.provider).await?;
        monteur.mount_personalized(&*self.provider, image, confiance, &manifeste, None, puce).await?;
        Ok(true)
    }

    /// Les processus de l'iPhone tels que les instruments les donnent (toutes les clés), par le tunnel CoreDevice.
    pub async fn processus_bruts(&self) -> Result<Vec<plist::Dictionary>> {
        let proxy = CoreDeviceProxy::connect(&*self.provider).await.context("tunnel")?;
        let port = proxy.tunnel_info().server_rsd_port;
        let mut tunnel = proxy.create_software_tunnel()?.to_async_handle();
        let flux = tunnel.connect_to_service_port(port).await.context("port RSD")?;
        let mut rsd = RsdHandshake::new(flux).await.context("poignée RSD")?;
        for _ in 0..4 {
            let essai = async {
                let mut dvt = RemoteServerClient::connect_rsd(&mut tunnel, &mut rsd).await?;
                let p = DeviceInfoClient::new(&mut dvt).await?.running_processes_raw().await?;
                anyhow::Ok(p)
            };
            if let Ok(Ok(p)) = tokio::time::timeout(Duration::from_secs(3), essai).await {
                return Ok(p);
            }
        }
        anyhow::bail!("instruments muets")
    }

    /// Ouvre l'app ios-scrcpy de l'iPhone sans XCTest ni WDA, en arrière-plan : rien ne change à l'écran. Déjà ouverte
    /// (avec ou sans WDA), elle reste comme elle est, sauf avec `relancer`.
    pub async fn ouvrir_app_mere(&self, bundle: &str, relancer: bool) -> Result<()> {
        self.lancer_app(bundle, relancer, true, Some(environnement_runner(&nom_machine()))).await
    }

    /// Ouvre une app par CoreDevice, à l'écran ou (`fond`) sans rien y changer.
    async fn lancer_app(&self, bundle: &str, relancer: bool, fond: bool, environnement: Option<plist::Dictionary>) -> Result<()> {
        let (provider, bundle) = (self.provider.clone(), bundle.to_owned());
        // à part, sur un fil d'attente : le client RSD ne passe pas dans une tâche partagée entre fils
        let ici = tokio::runtime::Handle::current();
        let travail = tokio::task::spawn_blocking(move || ici.block_on(async move {
            let proxy = CoreDeviceProxy::connect(&*provider).await.context("tunnel")?;
            let port = proxy.tunnel_info().server_rsd_port;
            let mut tunnel = proxy.create_software_tunnel()?.to_async_handle();
            let flux = tunnel.connect_to_service_port(port).await.context("port RSD")?;
            let mut rsd = RsdHandshake::new(flux).await.context("poignée RSD")?;
            let mut apps = AppServiceClient::connect_rsd(&mut tunnel, &mut rsd).await.context("service des apps")?;
            let options = fond.then(|| plist::Dictionary::from_iter([("__ActivateSuspended".to_owned(), plist::Value::Boolean(true))]));
            apps.launch_application(bundle, &[], relancer, false, environnement, options, None).await.map_err(|e| refus_ouverture(&e.to_string()))?;
            anyhow::Ok(())
        }));
        tokio::time::timeout(Duration::from_secs(15), travail).await.map_err(|_| anyhow!("l'iPhone n'a pas ouvert l'app en 15 s"))??
    }

    /// Les apps XCTest installées (les WDA).
    pub async fn runners_wda(&self) -> Result<Vec<String>> {
        let apps = InstallationProxyClient::connect(&*self.provider).await?.get_apps(Some("User"), None).await?;
        let mut runners: Vec<String> = apps.into_keys().filter(|b| b.ends_with(".xctrunner")).collect();
        runners.sort();
        Ok(runners)
    }

    /// Identifiants des profils de configuration installés (Réglages › Général › VPN et gestion de l'appareil).
    pub async fn profils(&self) -> Result<Vec<String>> {
        use idevice::IdeviceService;
        let mut mc = idevice::mcinstall::McInstallClient::connect(&*self.provider).await?;
        let l = mc.profiles().await?;
        Ok(l.get("OrderedIdentifiers")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_string().map(str::to_owned)).collect())
            .unwrap_or_default())
    }

    /// Dépose un profil de configuration : il attend dans Réglages (« Profil téléchargé ») qu'on le valide avec
    /// le code de l'iPhone (pas de supervision).
    pub async fn deposer_profil(&self, profil: Vec<u8>) -> Result<()> {
        use idevice::IdeviceService;
        let mut mc = idevice::mcinstall::McInstallClient::connect(&*self.provider).await?;
        mc.install_profile(profil).await?;
        Ok(())
    }

    /// Le registre matériel brut de la batterie (IOPMPowerSource).
    /// Organisation de l'écran d'accueil (pages, dossiers, Dock), en plist XML : se recopie telle quelle sur un
    /// autre iPhone avec `ranger_icones`.
    pub async fn icones(&self) -> Result<String> {
        use idevice::IdeviceService;
        let mut sb = idevice::springboardservices::SpringBoardServicesClient::connect(&*self.provider).await?;
        let etat = sb.get_icon_state(Some("2")).await?;
        let mut xml = Vec::new();
        etat.to_writer_xml(&mut xml)?;
        Ok(String::from_utf8(xml)?)
    }

    /// Range l'écran d'accueil comme `xml` (lu par `icones` sur un autre iPhone). Les apps absentes de cet iPhone
    /// sont ignorées par iOS ; celles qui n'y figurent pas finissent en dernière page.
    pub async fn ranger_icones(&self, xml: &str) -> Result<()> {
        use idevice::IdeviceService;
        let etat = plist::Value::from_reader_xml(xml.as_bytes())?;
        if etat.as_array().is_none() {
            bail!("organisation illisible (pas une liste de pages)");
        }
        let mut sb = idevice::springboardservices::SpringBoardServicesClient::connect(&*self.provider).await?;
        sb.set_icon_state(etat).await?;
        Ok(())
    }

    pub async fn registre_batterie(&self) -> Result<plist::Dictionary> {
        let mut diag = DiagnosticsRelayClient::connect(&*self.provider).await?;
        let reponse = diag.ioregistry(None, None, Some("IOPMPowerSource")).await?.ok_or_else(|| anyhow!("registre vide"))?;
        Ok(match reponse.get("IORegistry").and_then(|v| v.as_dictionary()) {
            Some(d) => d.clone(),
            None => reponse,
        })
    }

    /// L'iPhone est-il sur un Wi-Fi ? (une carte connectée a un canal) None : pas lisible.
    pub async fn sur_wifi(&self) -> Option<bool> {
        let lecture = async {
            let mut diag = DiagnosticsRelayClient::connect(&*self.provider).await.ok()?;
            for (nom, classe) in [(Some("AppleBCMWLANSkywalkInterface"), None), (None, Some("IO80211Interface"))] {
                let Some(r) = diag.ioregistry(None, nom, classe).await.ok().flatten() else { continue };
                let carte = r.get("IORegistry").and_then(|x| x.as_dictionary()).unwrap_or(&r);
                if !carte.is_empty() {
                    return Some(carte.get("IO80211Channel").is_some());
                }
            }
            None
        };
        tokio::time::timeout(Duration::from_secs(5), lecture).await.ok().flatten()
    }

    /// Batterie et température, lues dans le registre matériel (IOPMPowerSource).
    pub async fn batterie(&self) -> Result<Batterie> {
        let mut diag = DiagnosticsRelayClient::connect(&*self.provider).await?;
        let reponse = diag.ioregistry(None, None, Some("IOPMPowerSource")).await?.ok_or_else(|| anyhow!("registre vide"))?;
        let d = match reponse.get("IORegistry").and_then(|v| v.as_dictionary()) {
            Some(d) => d.clone(),
            None => reponse,
        };
        let entier = |cle: &str| d.get(cle).and_then(|v| v.as_signed_integer());
        let donnees = d.get("BatteryData").and_then(|v| v.as_dictionary());
        let dans = |cle: &str| donnees.and_then(|b| b.get(cle)).and_then(|v| v.as_signed_integer());
        let sante = match (dans("NominalChargeCapacity"), dans("DesignCapacity")) {
            // une batterie neuve dépasse souvent sa capacité nominale (101 %) : iOS affiche 100 %
            (Some(n), Some(o)) if o > 0 => Some(((n * 100 + o / 2) / o).min(100)),
            _ => None,
        };
        Ok(Batterie {
            pourcent: entier("CurrentCapacity"),
            sante,
            temperature: entier("Temperature").map(|t| t as f64 / 100.0),
            cycles: entier("CycleCount"),
            en_charge: d.get("IsCharging").and_then(|v| v.as_boolean()),
        })
    }

    /// Tunnel CoreDevice (iOS 17+) monté en espace utilisateur, puis poignée de main RSD.
    /// Renvoie le nombre de services annoncés par l'iPhone.
    pub async fn tunnel(&self) -> Result<usize> {
        let proxy = CoreDeviceProxy::connect(&*self.provider).await?;
        let port = proxy.tunnel_info().server_rsd_port;
        let mut poignee = proxy.create_software_tunnel()?.to_async_handle();
        let flux = poignee.connect_to_service_port(port).await?;
        Ok(RsdHandshake::new(flux).await?.services.len())
    }

    /// Une requête HTTP brute vers un port de l'iPhone (WDA écoute sur 8100), sans redirection de port.
    pub async fn http(&self, port: u16, methode: &str, chemin: &str) -> Result<String> {
        let mut connexion = self.provider.connect(port).await?;
        connexion
            .send_raw(format!("{methode} {chemin} HTTP/1.0\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n").as_bytes())
            .await?;
        let mut reponse = Vec::new();
        while let Ok(Ok(morceau)) = tokio::time::timeout(Duration::from_secs(3), connexion.read_any(65536)).await {
            if morceau.is_empty() {
                break;
            }
            reponse.extend(morceau);
        }
        Ok(String::from_utf8_lossy(&reponse).into_owned())
    }

    /// WDA répond-il sur l'iPhone ?
    pub async fn wda_vivant(&self) -> bool {
        matches!(tokio::time::timeout(Duration::from_secs(4), self.http(8100, "GET", "/status")).await,
                 Ok(Ok(r)) if r.contains("ready to accept"))
    }

    /// Tue sur l'iPhone les processus qui s'appellent exactement `nom` (par les services développeur, à travers
    /// le tunnel). Renvoie les noms tués. NB : sur iOS 27, le testeur WDA survit souvent au signal (à revoir).
    pub async fn tuer(&self, nom: &str) -> Result<Vec<String>> {
        // Un seul tunnel, deux connexions aux services développeur : une pour la liste des processus, une autre
        // avec ce seul canal pour le signal (sinon le lecteur de la connexion meurt en recevant un message pour
        // le canal de la liste déjà jeté, et l'ordre se perd). sendSignal:toPid: (SIGKILL) attend la réponse de
        // l'iPhone, contrairement à killPid:.
        let proxy = CoreDeviceProxy::connect(&*self.provider).await.context("tunnel")?;
        let port = proxy.tunnel_info().server_rsd_port;
        let mut tunnel = proxy.create_software_tunnel()?.to_async_handle();
        let flux = tunnel.connect_to_service_port(port).await.context("port RSD")?;
        let mut rsd = RsdHandshake::new(flux).await.context("poignée RSD")?;
        // L'iPhone ignore parfois une demande aux instruments (surtout après la mort du testeur XCTest) et la
        // suivante passe aussitôt : 3 s par essai, 4 essais.
        let mut liste = None;
        for _ in 0..4 {
            let essai = async {
                let mut dvt = RemoteServerClient::connect_rsd(&mut tunnel, &mut rsd).await?;
                let processus = DeviceInfoClient::new(&mut dvt).await?.running_processes().await?;
                anyhow::Ok(processus)
            };
            if let Ok(Ok(p)) = tokio::time::timeout(Duration::from_secs(3), essai).await {
                liste = Some(p);
                break;
            }
        }
        let cibles: Vec<_> = liste
            .ok_or_else(|| anyhow!("instruments muets après 4 essais"))?
            .into_iter()
            .filter(|p| p.name == nom)
            .collect();
        if cibles.is_empty() {
            return Ok(Vec::new());
        }
        let mut dvt = tokio::time::timeout(Duration::from_secs(5), RemoteServerClient::connect_rsd(&mut tunnel, &mut rsd))
            .await
            .map_err(|_| anyhow!("instruments muets"))?
            .context("DVT signal")?;
        let mut canal =
            dvt.make_channel("com.apple.instruments.server.services.processcontrol").await.context("canal signal")?;
        let mut tues = Vec::new();
        for p in &cibles {
            canal
                .call_method(Some("sendSignal:toPid:"), Some(vec![AuxValue::U32(9), AuxValue::U32(p.pid)]), true)
                .await
                .context("envoi du signal")?;
            // La réponse arrive, ou la connexion se ferme : tuer le testeur XCTest coupe les services développeur
            // de la session. Les deux veulent dire que l'ordre est passé ; la mort se confirme par le port de WDA.
            let _ = tokio::time::timeout(Duration::from_secs(5), canal.read_message()).await;
            tues.push(format!("{} ({})", p.name, p.pid));
        }
        Ok(tues)
    }

    /// Ferme WDA sur l'iPhone (sinon le testeur XCTest continue de tourner après nous) : poliment, puis on tue
    /// son processus.
    pub async fn arreter_wda(&self) -> bool {
        // /wda/shutdown ne ferme pas le testeur XCTest (il reste en vie, port 8100 ouvert) : on le tue directement.
        match self.tuer("WebDriverAgentRunner-Runner").await {
            Ok(tues) if tues.is_empty() => eprintln!("{} : aucun processus WDA trouvé", self.udid),
            Ok(_) => {}
            Err(e) => eprintln!("{} : WDA pas tué : {e:#}", self.udid),
        }
        for _ in 0..40 {
            if !self.wda_vivant().await {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        false
    }

    /// Lance WDA par XCTest et attend qu'il réponde. WDA vit tant que la poignée rendue n'est pas abandonnée.
    pub async fn lancer_wda(&self, bundle: &str, delai: Duration) -> Result<WdaBridgedRunHandle> {
        let mut proxy = InstallationProxyClient::connect(&*self.provider).await?;
        let mut config = TestConfig::from_installation_proxy(&mut proxy, bundle, None).await?;
        // l'écran de l'app de l'iPhone (crates/scx-iphone) montre quelle ferme le pilote
        config.runner_env = Some(environnement_runner(&nom_machine()));
        Ok(XCUITestService::new(self.provider.clone()).run_until_wda_ready_with_bridge(config, delai).await?)
    }
}

/// Un refus d'ouverture d'iOS en clair : son erreur brute fait des milliers de caractères.
fn refus_ouverture(brut: &str) -> anyhow::Error {
    if brut.contains("invalid code signature") || brut.contains("explicitly trusted") {
        return anyhow!("iOS n'a pas encore validé l'app : connecte l'iPhone à un Wi-Fi, puis réessaie");
    }
    let raison = brut.split("NSLocalizedFailureReason\": String(\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or(brut);
    anyhow!("iOS refuse d'ouvrir l'app : {}", raison.chars().take(160).collect::<String>())
}

/// Un identifiant d'hôte au format UUID, tiré au hasard (pas besoin d'une bibliothèque pour ça).
fn identifiant_hote() -> String {
    let mut octets = [0u8; 16];
    let graine = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let mut x = graine ^ (std::process::id() as u128) << 64;
    for o in octets.iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *o = x as u8;
    }
    octets[6] = (octets[6] & 0x0f) | 0x40;
    octets[8] = (octets[8] & 0x3f) | 0x80;
    let h: String = octets.iter().map(|o| format!("{o:02X}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// Une étape de diagnostic chronométrée.
#[derive(Debug, Serialize)]
pub struct Etape {
    pub nom: &'static str,
    pub ms: u128,
    pub ok: bool,
    pub detail: String,
}

pub async fn chronometrer<T, F>(nom: &'static str, f: F, montrer: impl Fn(&T) -> String) -> Etape
where
    F: std::future::Future<Output = Result<T>>,
{
    let debut = Instant::now();
    let resultat = tokio::time::timeout(Duration::from_secs(60), f).await;
    let ms = debut.elapsed().as_millis();
    match resultat {
        Ok(Ok(v)) => Etape { nom, ms, ok: true, detail: montrer(&v) },
        Ok(Err(e)) => Etape { nom, ms, ok: false, detail: format!("{e:#}") },
        Err(_) => Etape { nom, ms, ok: false, detail: "pas de réponse en 60 s".into() },
    }
}

/// Tout ce qu'on sait lire sans rien changer sur l'iPhone.
pub async fn diagnostic(iphone: &Iphone) -> Vec<Etape> {
    vec![
        chronometrer(
            "jumelage",
            async {
                if iphone.dossier_jumelage().await { Ok("dossier présent") } else { Err(anyhow!("aucun dossier : « Se fier » à faire")) }
            },
            |t| t.to_string(),
        )
        .await,
        chronometrer("infos", iphone.infos(), |i| format!("{} · {} · iOS {}", i.nom, i.modele, i.ios)).await,
        chronometrer("mode développeur", iphone.mode_developpeur(), |b| if *b { "activé".into() } else { "coupé".into() })
            .await,
        chronometrer("image développeur", iphone.images_montees(), |n| format!("{n} image(s) montée(s)")).await,
        chronometrer("WDA installé", iphone.runners_wda(), |r| if r.is_empty() { "aucun".into() } else { r.join(", ") })
            .await,
        chronometrer("batterie", iphone.batterie(), |b| {
            format!(
                "{} % · santé {} · {} · {} cycles",
                b.pourcent.map_or("?".into(), |p| p.to_string()),
                b.sante.map_or("?".into(), |p| format!("{p} %")),
                b.temperature.map_or("?".into(), |t| format!("{t:.1} °C")),
                b.cycles.map_or("?".into(), |c| c.to_string())
            )
        })
        .await,
        chronometrer("tunnel iOS 17+", iphone.tunnel(), |n| format!("{n} services RSD")).await,
    ]
}

/// Identifiant du profil Wi-Fi posé par la ferme pour ce réseau (le même à chaque fois : il remplace l'ancien).
pub fn id_profil_wifi(ssid: &str) -> String {
    let propre: String = ssid.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    format!("com.nunosint.scx.wifi.{propre}")
}

/// Profil de configuration (.mobileconfig) qui fait rejoindre ce Wi-Fi à l'iPhone, tout seul et à chaque fois.
/// Proxy HTTP(S) du réseau Wi-Fi posé par le profil (sans supervision, iOS ne prend un proxy que par réseau) :
/// un serveur (hôte, port, identifiants facultatifs) ou une adresse de configuration automatique (.pac).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ProxyWifi {
    pub hote: String,
    pub port: u16,
    pub utilisateur: String,
    pub mdp: String,
    pub pac: String,
}

pub fn profil_wifi(ssid: &str, mdp: &str, proxy: Option<&ProxyWifi>) -> Vec<u8> {
    use std::hash::{Hash, Hasher};
    // UUID stables, tirés du nom du réseau : reposé, le profil remplace le précédent au lieu de s'ajouter
    let uuid = |graine: &str| {
        let mut a = std::collections::hash_map::DefaultHasher::new();
        (graine, ssid).hash(&mut a);
        let mut b = std::collections::hash_map::DefaultHasher::new();
        (ssid, graine, 7u8).hash(&mut b);
        let h = format!("{:016X}{:016X}", a.finish(), b.finish());
        format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
    };
    let id = id_profil_wifi(ssid);
    let mut wifi = plist::Dictionary::new();
    wifi.insert("PayloadType".into(), "com.apple.wifi.managed".into());
    wifi.insert("PayloadVersion".into(), 1.into());
    wifi.insert("PayloadIdentifier".into(), format!("{id}.reseau").into());
    wifi.insert("PayloadUUID".into(), uuid("reseau").into());
    wifi.insert("PayloadDisplayName".into(), format!("Wi-Fi {ssid}").into());
    wifi.insert("SSID_STR".into(), ssid.into());
    wifi.insert("HIDDEN_NETWORK".into(), false.into());
    wifi.insert("AutoJoin".into(), true.into());
    if mdp.is_empty() {
        wifi.insert("EncryptionType".into(), "None".into());
    } else {
        wifi.insert("EncryptionType".into(), "WPA".into());
        wifi.insert("Password".into(), mdp.into());
    }
    match proxy {
        Some(x) if !x.pac.is_empty() => {
            wifi.insert("ProxyType".into(), "Auto".into());
            wifi.insert("ProxyPACURL".into(), x.pac.clone().into());
        }
        Some(x) if !x.hote.is_empty() => {
            wifi.insert("ProxyType".into(), "Manual".into());
            wifi.insert("ProxyServer".into(), x.hote.clone().into());
            wifi.insert("ProxyServerPort".into(), (x.port as u64).into());
            if !x.utilisateur.is_empty() {
                wifi.insert("ProxyUsername".into(), x.utilisateur.clone().into());
                wifi.insert("ProxyPassword".into(), x.mdp.clone().into());
            }
        }
        _ => {}
    }
    let mut p = plist::Dictionary::new();
    p.insert("PayloadType".into(), "Configuration".into());
    p.insert("PayloadVersion".into(), 1.into());
    p.insert("PayloadIdentifier".into(), id.into());
    p.insert("PayloadUUID".into(), uuid("profil").into());
    p.insert("PayloadDisplayName".into(), format!("Wi-Fi {ssid} (ios-scrcpy)").into());
    p.insert("PayloadDescription".into(), format!("Rejoint le Wi-Fi {ssid} tout seul. Posé par la ferme ios-scrcpy.").into());
    p.insert("PayloadOrganization".into(), "ios-scrcpy".into());
    p.insert("PayloadRemovalDisallowed".into(), false.into());
    p.insert("PayloadContent".into(), plist::Value::Array(vec![plist::Value::Dictionary(wifi)]));
    let mut xml = Vec::new();
    let _ = plist::Value::Dictionary(p).to_writer_xml(&mut xml);
    xml
}

#[cfg(test)]
mod essais_wifi {
    #[test]
    fn profil_wifi_stable_et_lisible() {
        let p = super::profil_wifi("Ma Box 5G", "motdepasse1", None);
        assert_eq!(p, super::profil_wifi("Ma Box 5G", "motdepasse1", None), "même réseau, même profil : il remplace l'ancien");
        let v = plist::Value::from_reader_xml(&p[..]).unwrap();
        let d = v.as_dictionary().unwrap();
        assert_eq!(d["PayloadIdentifier"].as_string(), Some("com.nunosint.scx.wifi.ma-box-5g"));
        let w = d["PayloadContent"].as_array().unwrap()[0].as_dictionary().unwrap();
        assert_eq!(w["SSID_STR"].as_string(), Some("Ma Box 5G"));
        assert_eq!(w["EncryptionType"].as_string(), Some("WPA"));
        assert_eq!(w["AutoJoin"].as_boolean(), Some(true));
        let ouvert = plist::Value::from_reader_xml(&super::profil_wifi("Gare", "", None)[..]).unwrap();
        let w = ouvert.as_dictionary().unwrap()["PayloadContent"].as_array().unwrap()[0].as_dictionary().unwrap().clone();
        assert_eq!(w["EncryptionType"].as_string(), Some("None"));
        assert!(w.get("Password").is_none());
        assert!(w.get("ProxyType").is_none(), "pas de proxy demandé : aucune clé de proxy");
    }

    #[test]
    fn profil_wifi_avec_proxy() {
        let x = super::ProxyWifi { hote: "10.0.0.2".into(), port: 3128, utilisateur: "u".into(), mdp: "secret".into(), pac: String::new() };
        let v = plist::Value::from_reader_xml(&super::profil_wifi("Box", "motdepasse1", Some(&x))[..]).unwrap();
        let w = v.as_dictionary().unwrap()["PayloadContent"].as_array().unwrap()[0].as_dictionary().unwrap().clone();
        assert_eq!(w["ProxyType"].as_string(), Some("Manual"));
        assert_eq!(w["ProxyServer"].as_string(), Some("10.0.0.2"));
        assert_eq!(w["ProxyServerPort"].as_unsigned_integer(), Some(3128));
        assert_eq!(w["ProxyUsername"].as_string(), Some("u"));
        let pac = super::ProxyWifi { pac: "http://exemple/p.pac".into(), ..Default::default() };
        let v = plist::Value::from_reader_xml(&super::profil_wifi("Box", "motdepasse1", Some(&pac))[..]).unwrap();
        let w = v.as_dictionary().unwrap()["PayloadContent"].as_array().unwrap()[0].as_dictionary().unwrap().clone();
        assert_eq!(w["ProxyType"].as_string(), Some("Auto"));
        assert_eq!(w["ProxyPACURL"].as_string(), Some("http://exemple/p.pac"));
        assert!(w.get("ProxyServer").is_none());
    }
}

/// Nom de cette machine (celui du réseau, sans « .local »), donné au runner WDA.
pub fn nom_machine() -> String {
    let nom = systeme::nom_reseau();
    nom.strip_suffix(".local").map(str::to_string).unwrap_or(nom)
}

/// Variables passées au runner WDA : nom et version de la ferme (SCX_MACHINE, SCX_VERSION).
pub fn environnement_runner(machine: &str) -> plist::Dictionary {
    let mut d = plist::Dictionary::new();
    if !machine.is_empty() {
        d.insert("SCX_MACHINE".into(), plist::Value::String(machine.into()));
    }
    d.insert("SCX_VERSION".into(), plist::Value::String(env!("CARGO_PKG_VERSION").into()));
    d
}

#[cfg(test)]
mod essais_runner {
    #[test]
    fn refus_d_ouverture_en_clair() {
        let e = super::refus_ouverture("Dictionary({\"x\": String(\"has an invalid code signature, inadequate\")})").to_string();
        assert!(e.contains("Wi-Fi") && e.len() < 120, "{e}");
        let e = super::refus_ouverture("{\"NSLocalizedFailureReason\": String(\"Locked\"), \"b\": 1}").to_string();
        assert_eq!(e, "iOS refuse d'ouvrir l'app : Locked");
    }

    #[test]
    fn environnement_du_runner() {
        let d = super::environnement_runner("serveur1");
        assert_eq!(d.get("SCX_MACHINE").and_then(|v| v.as_string()), Some("serveur1"));
        assert_eq!(d.get("SCX_VERSION").and_then(|v| v.as_string()), Some(env!("CARGO_PKG_VERSION")));
        assert!(super::environnement_runner("").get("SCX_MACHINE").is_none());
        let nom = super::nom_machine();
        assert!(!nom.is_empty() && !nom.ends_with(".local"), "{nom}");
    }
}
