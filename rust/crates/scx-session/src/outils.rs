//! Ce qui se lit ou se fait sans toucher l'écran : fiche de l'iPhone, apps installées, redémarrage, arbre.

use anyhow::{Context, Result, anyhow};
use idevice::core_device::AppServiceClient;
use idevice::{IdeviceService, ReadWrite, RsdService};
use idevice::diagnostics_relay::DiagnosticsRelayClient;
use idevice::installation_proxy::InstallationProxyClient;
use idevice::lockdown::LockdownClient;
use idevice::provider::IdeviceProvider;
use plist::Value as P;
use serde_json::{Value, json};

pub const ETIQUETTES: &[(&str, &str)] = &[
    ("nom", "Nom"), ("modele", "Modèle"), ("couleur", "Couleur"), ("capacite_go", "Capacité (Go)"), ("puce", "Puce"),
    ("reference", "Référence"), ("region", "Vendu pour"), ("vente", "Vente"), ("fabrication", "Fabriqué"),
    ("ios", "iOS"), ("serie", "Numéro de série"), ("imei", "IMEI"), ("udid", "UDID"), ("ecid", "ECID"), ("activation", "Activation"),
    ("langue", "Langue"), ("fuseau", "Fuseau horaire"), ("decalage_horloge_s", "Décalage d'horloge (s)"),
    ("stockage_libre_go", "Stockage libre (Go)"), ("stockage_total_go", "Stockage total (Go)"),
    ("batterie_pct", "Batterie (%)"), ("en_charge", "En charge"), ("branche", "Branché"), ("chargee", "Chargée"),
    ("sante_pct", "Capacité maximale (%)"), ("cycles", "Cycles de charge"), ("tension_mv", "Tension (mV)"),
    ("courant_ma", "Courant (mA)"), ("chargeur_w", "Chargeur (W)"), ("temperature", "Température"),
    ("wifi_bande", "Wi-Fi : bande"), ("wifi_canal", "Wi-Fi : canal"), ("wifi_largeur_mhz", "Wi-Fi : largeur (MHz)"),
    ("wifi_reseau", "Wi-Fi : réseau"), ("wifi_mac", "Wi-Fi : adresse"), ("operateur", "Opérateur"), ("telephone", "Numéro"), ("iccid", "ICCID"), ("sim", "Carte SIM"),
];

fn json_de(v: Option<&P>) -> Value {
    match v {
        Some(P::String(s)) => json!(s),
        Some(P::Boolean(b)) => json!(b),
        Some(P::Integer(i)) => i.as_signed().map(|n| json!(n)).or(i.as_unsigned().map(|n| json!(n))).unwrap_or(Value::Null),
        Some(P::Real(r)) => json!(r),
        _ => Value::Null,
    }
}

fn nombre(v: Option<&P>) -> Option<f64> {
    match v? {
        P::Integer(i) => i.as_signed().map(|n| n as f64).or(i.as_unsigned().map(|n| n as f64)),
        P::Real(r) => Some(*r),
        _ => None,
    }
}

/// La fiche de l'iPhone, mêmes clefs que la session Python : {infos, etiquettes}
pub async fn infos(provider: &dyn IdeviceProvider) -> Result<Value> {
    let mut ld = LockdownClient::connect(provider).await?;
    ld.start_session(&provider.get_pairing_file().await?).await?;
    let tout = ld.get_value(None, None).await?;
    let v = tout.as_dictionary().ok_or_else(|| anyhow!("lockdown : réponse inattendue"))?.clone();
    let disque = ld.get_value(None, Some("com.apple.disk_usage")).await.ok().and_then(|d| d.as_dictionary().cloned()).unwrap_or_default();
    let langue = ld.get_value(Some("Locale"), Some("com.apple.international")).await.ok();
    let mut diag = DiagnosticsRelayClient::connect(provider).await?;
    let batterie = diag
        .ioregistry(None, None, Some("IOPMPowerSource"))
        .await
        .ok()
        .flatten()
        .map(|r| r.get("IORegistry").and_then(|x| x.as_dictionary()).cloned().unwrap_or(r))
        .unwrap_or_default();
    // Le Wi-Fi : bande, canal, largeur (le nom du réseau est masqué par iOS)
    // (comme pymobiledevice3 : l'entrée AppleBCMWLANSkywalkInterface, sinon la classe IO80211Interface)
    let mut wifi = plist::Dictionary::new();
    for (nom, classe) in [(Some("AppleBCMWLANSkywalkInterface"), None), (None, Some("IO80211Interface"))] {
        if let Some(r) = diag.ioregistry(None, nom, classe).await.ok().flatten() {
            wifi = r.get("IORegistry").and_then(|x| x.as_dictionary()).cloned().unwrap_or(r);
            if !wifi.is_empty() {
                break;
            }
        }
    }
    let donnees = batterie.get("BatteryData").and_then(|x| x.as_dictionary()).cloned().unwrap_or_default();
    let sante = nombre(donnees.get("MaximumCapacityPercent")).map(|v| v.min(100.0)).or_else(|| {
        match (nombre(donnees.get("NominalChargeCapacity")), nombre(donnees.get("DesignCapacity"))) {
            (Some(n), Some(d)) if d > 0.0 => Some((100.0 * n / d).round().min(100.0)),
            _ => None,
        }
    });
    let adaptateur = batterie.get("AdapterDetails").and_then(|x| x.as_dictionary()).cloned().unwrap_or_default();
    let operateurs: Vec<String> = v
        .get("CarrierBundleInfoArray")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|c| c.as_dictionary()?.get("CFBundleIdentifier")?.as_string().map(|s| s.replace("com.apple.", "")))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    // numéro de chaque puce, eSIM comprise : iOS ne donne pas toujours le numéro de téléphone d'une eSIM
    let mut iccid: Vec<String> = v
        .get("CarrierBundleInfoArray")
        .and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|c| c.as_dictionary()?.get("IntegratedCircuitCardIdentity")?.as_string().map(str::to_owned)).collect())
        .unwrap_or_default();
    iccid.retain(|i| !i.is_empty());
    let maintenant = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    let go = |cle: &str, arrondi: f64| nombre(disque.get(cle)).map(|n| ((n / 1e9) * arrondi).round() / arrondi);
    let s = |cle: &str| json_de(v.get(cle));
    let txt = |cle: &str| match v.get(cle) {
        Some(plist::Value::String(x)) => x.clone(),
        Some(plist::Value::Integer(i)) => i.as_signed().map(|n| n.to_string()).unwrap_or_default(),
        _ => String::new(),
    };
    let (modele, udid) = (txt("ProductType"), txt("UniqueDeviceID"));
    let (boitier, avant, numero, region, serie) = (txt("DeviceEnclosureColor"), txt("DeviceColor"), txt("ModelNumber"), txt("RegionInfo"), txt("SerialNumber"));
    let d = scx_device::details::decrire(&scx_device::details::Brut {
        modele: &modele,
        udid: &udid,
        couleur_boitier: &boitier,
        couleur_avant: &avant,
        numero_modele: &numero,
        region: &region,
        serie: &serie,
        disque_octets: nombre(disque.get("TotalDiskCapacity")).map(|n| n as u64),
    });
    let vide = |x: &str| if x.is_empty() { Value::Null } else { json!(x) };
    let infos = json!({
        "couleur": if d.couleur.is_empty() { vide(&d.couleur_code).as_str().map(|c| json!(format!("code {c}"))).unwrap_or(Value::Null) } else { json!(d.couleur) },
        "couleur_hex": vide(&d.couleur_hex), "puce": vide(&d.puce), "capacite_go": d.stockage_go,
        "reference": vide(&d.reference), "region": vide(&d.region), "vente": vide(&d.vente), "fabrication": vide(&d.fabrication),
        "ecid": vide(&d.ecid), "imei": s("InternationalMobileEquipmentIdentity"), "activation": s("ActivationState"),
        "nom": s("DeviceName"), "modele": s("ProductType"),
        "ios": format!("{} ({})", v.get("ProductVersion").and_then(|x| x.as_string()).unwrap_or("?"), v.get("BuildVersion").and_then(|x| x.as_string()).unwrap_or("?")),
        "serie": s("SerialNumber"), "udid": s("UniqueDeviceID"),
        "langue": json_de(langue.as_ref()), "fuseau": s("TimeZone"),
        "decalage_horloge_s": nombre(v.get("TimeIntervalSince1970")).map(|t| (t - maintenant).round()),
        "stockage_libre_go": go("AmountDataAvailable", 10.0), "stockage_total_go": go("TotalDiskCapacity", 1.0),
        "batterie_pct": json_de(batterie.get("CurrentCapacity")), "en_charge": json_de(batterie.get("IsCharging")),
        "branche": json_de(batterie.get("ExternalConnected")), "chargee": json_de(batterie.get("FullyCharged")),
        "sante_pct": sante, "cycles": json_de(batterie.get("CycleCount")), "tension_mv": json_de(batterie.get("Voltage")),
        "courant_ma": json_de(batterie.get("InstantAmperage")), "chargeur_w": json_de(adaptateur.get("Watts")),
        "temperature": "non fournie par iOS",
        "wifi_bande": json_de(wifi.get("IO80211Band")), "wifi_canal": json_de(wifi.get("IO80211Channel")),
        "wifi_largeur_mhz": json_de(wifi.get("IO80211ChannelBandwidth")), "wifi_reseau": "masqué par iOS", "wifi_mac": s("WiFiAddress"),
        "operateur": if operateurs.is_empty() { Value::Null } else { json!(operateurs.join(", ")) },
        "telephone": s("PhoneNumber"), "iccid": if iccid.is_empty() { Value::Null } else { json!(iccid.join(", ")) },
        "sim": v.get("SIMStatus").and_then(|x| x.as_string()).unwrap_or("").replace("kCTSIMSupportSIMStatus", ""),
    });
    Ok(json!({"infos": infos, "etiquettes": ETIQUETTES.iter().map(|(k, e)| json!([k, e])).collect::<Vec<_>>()}))
}

/// Les apps de l'utilisateur : [bundle, nom, version], triées par nom
pub async fn apps(provider: &dyn IdeviceProvider) -> Result<Value> {
    let liste = InstallationProxyClient::connect(provider).await?.get_apps(Some("User"), None).await?;
    let mut apps: Vec<(String, String, String)> = liste
        .into_iter()
        .map(|(b, a)| {
            let d = a.as_dictionary();
            let lire = |k: &str| d.and_then(|d| d.get(k)).and_then(|x| x.as_string()).unwrap_or("").to_owned();
            let nom = Some(lire("CFBundleDisplayName")).filter(|n| !n.is_empty()).unwrap_or_else(|| lire("CFBundleName"));
            (b, nom, lire("CFBundleShortVersionString"))
        })
        .collect();
    apps.sort_by_key(|a| a.1.to_lowercase());
    Ok(json!(apps.into_iter().map(|(b, n, v)| json!([b, n, v])).collect::<Vec<_>>()))
}

/// Les vrais logos des apps (PNG, en base64), lus sur l'iPhone par SpringBoard ; une app sans logo est sautée.
/// Au plus 60 par appel, sur une seule connexion.
pub async fn icones(provider: &dyn IdeviceProvider, bundles: &[String]) -> Result<Value> {
    use base64::Engine;
    let mut sb = idevice::springboardservices::SpringBoardServicesClient::connect(provider).await?;
    let mut sortie = serde_json::Map::new();
    for b in bundles.iter().take(60) {
        if let Ok(Ok(png)) = tokio::time::timeout(std::time::Duration::from_secs(4), sb.get_icon_pngdata(b.clone())).await {
            if !png.is_empty() {
                sortie.insert(b.clone(), json!(base64::engine::general_purpose::STANDARD.encode(png)));
            }
        }
    }
    Ok(Value::Object(sortie))
}

/// Le chemin du paquet d'une app sur l'iPhone : les processus ne portent que le chemin de leur exécutable.
pub async fn chemin_app(provider: &dyn IdeviceProvider, bundle: &str) -> Result<String> {
    let apps = InstallationProxyClient::connect(provider).await?.get_apps(None, Some(vec![bundle.to_owned()])).await?;
    apps.get(bundle)
        .and_then(|a| a.as_dictionary()?.get("Path")?.as_string().map(str::to_owned))
        .ok_or_else(|| anyhow!("app introuvable : {bundle}"))
}

/// Un processus fait-il partie de l'app ? Son exécutable est dans le paquet (`paquet` : clef Path de
/// installation_proxy ; `url` : chemin de l'exécutable donné par AppService).
pub fn dans_le_paquet(paquet: &str, url: &str) -> bool {
    let paquet = paquet.trim_end_matches('/');
    !paquet.is_empty() && url.contains(&format!("{paquet}/"))
}

/// Ferme une app : tue (SIGKILL) ses processus par AppService, dans le tunnel CoreDevice. Rend le nombre tués.
pub async fn fermer_app(provider: &dyn IdeviceProvider, bundle: &str) -> Result<usize> {
    let paquet = chemin_app(provider, bundle).await?;
    let mut t = tokio::time::timeout(std::time::Duration::from_secs(30), crate::doigt::tunnel(provider))
        .await
        .map_err(|_| anyhow!("tunnel : pas de réponse"))??;
    let mut apps = AppServiceClient::<Box<dyn ReadWrite>>::connect_rsd(&mut t.adaptateur, &mut t.rsd)
        .await
        .context("AppService (image développeur montée ?)")?;
    let mut n = 0;
    for p in apps.list_processes().await.context("liste des processus")? {
        let url = p.executable_url.as_ref().map(|u| u.relative.as_str()).unwrap_or("");
        if dans_le_paquet(&paquet, url) {
            apps.send_signal(p.pid, 9).await.context("signal")?;
            n += 1;
        }
    }
    Ok(n)
}

/// Les apps de l'utilisateur à fermer avant un changement de réseau : leurs paquets, sauf ios-scrcpy (elle tient la
/// session) et les VPN (fermer l'app couperait le tunnel).
pub async fn paquets_a_fermer(provider: &dyn IdeviceProvider) -> Result<Vec<String>> {
    let liste = InstallationProxyClient::connect(provider).await?.get_apps(Some("User"), None).await?;
    Ok(liste
        .iter()
        .filter(|(b, _)| a_fermer(b))
        .filter_map(|(_, a)| a.as_dictionary()?.get("Path")?.as_string().map(str::to_owned))
        .collect())
}

fn a_fermer(bundle: &str) -> bool {
    let b = bundle.to_lowercase();
    !["nunosint", "vpn", "betconv", "wireguard", "tailscale"].iter().any(|x| b.contains(x))
}

pub async fn redemarrer(provider: &dyn IdeviceProvider) -> Result<()> {
    DiagnosticsRelayClient::connect(provider).await?.restart().await?;
    Ok(())
}

/// L'arbre des éléments, une ligne par élément : décalage, type, nom, position.
pub fn lignes_arbre(e: &Value, profondeur: usize, sortie: &mut Vec<String>) {
    let nom = ["name", "label", "value"].iter().find_map(|k| e[*k].as_str().filter(|s| !s.is_empty())).unwrap_or("");
    let r = &e["rect"];
    let n = |k: &str| r[k].as_f64().map(|v| if v.fract() == 0.0 { format!("{}", v as i64) } else { format!("{v}") }).unwrap_or("0".into());
    let type_ = e["type"].as_str().unwrap_or("?");
    if type_ != "Other" || !nom.is_empty() {
        let court: String = nom.chars().take(50).collect();
        sortie.push(format!("{}{type_}  {court:<50} {},{} {}×{}", "  ".repeat(profondeur), n("x"), n("y"), n("width"), n("height")));
    }
    if let Some(enfants) = e["children"].as_array() {
        for c in enfants {
            lignes_arbre(c, profondeur + 1, sortie);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn apps_fermees_avant_le_wifi() {
        assert!(super::a_fermer("fr.appexemple3") && super::a_fermer("com.apple.TestFlight"));
        assert!(!super::a_fermer("com.surfshark.vpnclient.ios") && !super::a_fermer("com.nunosint.iphonecontrol.wda.xctrunner"));
    }

    #[test]
    fn processus_dans_le_paquet() {
        let paquet = "/private/var/containers/Bundle/Application/ABC/Calculator.app/";
        assert!(super::dans_le_paquet(paquet, "file:///private/var/containers/Bundle/Application/ABC/Calculator.app/Calculator"));
        assert!(!super::dans_le_paquet(paquet, "/private/var/containers/Bundle/Application/ABC/Calculator.appex/x"));
        assert!(!super::dans_le_paquet("/", "/usr/bin/x"));
        assert!(!super::dans_le_paquet("", "/x"));
    }

    #[test]
    fn arbre_saute_les_other_sans_nom() {
        let e = serde_json::json!({"type": "Application", "name": "Réglages", "rect": {"x": 0, "y": 0, "width": 390, "height": 844},
            "children": [{"type": "Other", "rect": {}, "children": [{"type": "Button", "label": "OK", "rect": {"x": 10, "y": 20.5, "width": 30, "height": 40}}]}]});
        let mut l = Vec::new();
        super::lignes_arbre(&e, 0, &mut l);
        assert_eq!(l.len(), 2);
        assert!(l[0].starts_with("Application  Réglages"));
        assert!(l[1].starts_with("    Button  OK"));
        assert!(l[1].ends_with("10,20.5 30×40"));
    }
}
