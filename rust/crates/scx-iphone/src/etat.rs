//! Ce que l'app montre de l'iPhone : lu dans son propre processus (UIKit côté iOS, getifaddrs et statfs ici),
//! sans passer par WDA ni par la ferme. Les déductions (réseau principal, VPN, partage) sont faites ici.

use crate::machines::Machine;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Charge {
    #[default]
    Inconnue,
    Debranche,
    EnCharge,
    Pleine,
}

/// Pilotage par une ferme : l'app est alors lancée par XCTest (WDA tourne dans ce processus).
#[derive(Clone, Debug, Default)]
pub struct Pilotage {
    /// lancée par XCTest (la ferme), pas depuis l'écran d'accueil
    pub mode_test: bool,
    /// WDA écoute sur le port 8100 de l'iPhone
    pub wda_repond: bool,
    /// nom de la machine de la ferme (SCX_MACHINE, transmis au lancement de WDA)
    pub machine: Option<String>,
    pub version_ferme: Option<String>,
    /// début du pilotage (secondes Unix)
    pub depuis: Option<u64>,
}

/// Une autorisation d'iOS (Réglages › ios-scrcpy).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EtatAcces {
    ADemander,
    Autorise,
    /// une partie seulement (photos choisies, par exemple)
    Limite,
    Refuse,
    /// demandé, mais iOS ne dit pas la réponse (réseau local)
    Demande,
    /// pas sur cet iPhone
    Absent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Acces {
    pub nom: String,
    pub etat: EtatAcces,
}

#[derive(Clone, Debug, Default)]
pub struct Etat {
    pub nom: String,
    /// identifiant matériel : iPhone17,1
    pub modele: String,
    pub ios: String,
    /// 0 à 100, None si iOS ne la donne pas (simulateur)
    pub batterie: Option<u8>,
    pub charge: Charge,
    pub economie_energie: bool,
    /// 0 normal, 1 tiède, 2 chaud, 3 critique
    pub thermique: u8,
    pub allume_depuis_s: u64,
    pub memoire_mo: u64,
    /// (libre, total) en Mo
    pub stockage: Option<(u64, u64)>,
    pub fuseau: String,
    pub langue: String,
    /// adresses par interface (en0 Wi-Fi, pdp_ip* cellulaire, utun* tunnels, bridge* partage)
    pub interfaces: BTreeMap<String, Vec<String>>,
    /// interfaces qu'iOS déclare VPN (clés __SCOPED__ de CFNetworkCopySystemProxySettings) ; None hors iOS
    pub vpn_systeme: Option<Vec<String>>,
    pub pilotage: Pilotage,
    pub machines: Vec<Machine>,
    /// version de l'app (celle de scx)
    pub version: String,
    /// identifiant de l'app (celui du runner WDA)
    pub identifiant: String,
    /// autorisations de l'app, lues seulement quand la page Réglages est ouverte
    pub acces: Vec<Acces>,
    /// les questions d'iOS sont en train d'être posées
    pub acces_en_cours: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reseau {
    Wifi,
    Cellulaire,
    Filaire,
    Aucun,
}

impl Reseau {
    pub fn texte(self) -> &'static str {
        match self {
            Reseau::Wifi => "Wi-Fi",
            Reseau::Cellulaire => "Cellulaire",
            Reseau::Filaire => "Filaire",
            Reseau::Aucun => "Aucun",
        }
    }
    pub fn icone(self) -> &'static str {
        match self {
            Reseau::Wifi => "wifi",
            Reseau::Cellulaire => "antenne",
            Reseau::Filaire => "partage",
            Reseau::Aucun => "alerte",
        }
    }
}

const TUNNELS: [&str; 5] = ["utun", "ipsec", "ppp", "tun", "tap"];

/// Le genre d'une interface d'après son nom (celui d'iOS).
pub fn genre(nom: &str) -> &'static str {
    if nom == "en0" {
        "wifi"
    } else if nom.starts_with("pdp_ip") {
        "cellulaire"
    } else if nom.starts_with("bridge") {
        "partage"
    } else if TUNNELS.iter().any(|t| nom.starts_with(t)) {
        "tunnel"
    } else if nom.starts_with("en") {
        "filaire"
    } else {
        "autre"
    }
}

impl Etat {
    /// Le réseau par lequel sort l'iPhone : le Wi-Fi s'il a une adresse, sinon le cellulaire, sinon un câble.
    pub fn reseau(&self) -> Reseau {
        let a = |g: &str| self.interfaces.iter().any(|(n, v)| genre(n) == g && !v.is_empty());
        if a("wifi") {
            Reseau::Wifi
        } else if a("cellulaire") {
            Reseau::Cellulaire
        } else if a("filaire") {
            Reseau::Filaire
        } else {
            Reseau::Aucun
        }
    }

    /// Tunnels VPN montés. Sur l'iPhone, ceux qu'iOS déclare : il garde des tunnels à lui, avec adresse
    /// (ipsec* de l'opérateur pour la VoLTE et les appels Wi-Fi, utun* de services Apple), qui ne sont pas des VPN.
    /// Ailleurs (essais), une interface utun/ipsec… avec une adresse routable.
    pub fn vpn(&self) -> Vec<&str> {
        match &self.vpn_systeme {
            Some(l) => {
                let mut v: Vec<&str> = l.iter().map(String::as_str).filter(|n| genre(n) == "tunnel").collect();
                v.sort_unstable();
                v.dedup();
                v
            }
            None => self.interfaces.iter().filter(|(n, v)| genre(n) == "tunnel" && !v.is_empty()).map(|(n, _)| n.as_str()).collect(),
        }
    }

    pub fn partage_connexion(&self) -> bool {
        self.interfaces.keys().any(|n| genre(n) == "partage")
    }

    /// Première adresse IPv4 du réseau principal (sinon la première adresse).
    pub fn adresse(&self) -> Option<&str> {
        let g = match self.reseau() {
            Reseau::Wifi => "wifi",
            Reseau::Cellulaire => "cellulaire",
            Reseau::Filaire => "filaire",
            Reseau::Aucun => return None,
        };
        let v: Vec<&String> = self.interfaces.iter().filter(|(n, _)| genre(n) == g).flat_map(|(_, a)| a).collect();
        v.iter().find(|a| !a.contains(':')).or(v.first()).map(|a| a.as_str())
    }

    /// La machine qui pilote l'iPhone en ce moment, si WDA tourne.
    pub fn pilote_par(&self) -> Option<&str> {
        (self.pilotage.mode_test && self.pilotage.wda_repond).then(|| self.pilotage.machine.as_deref().unwrap_or(crate::machines::SANS_NOM))
    }
}

/// Adresses IP des interfaces actives, sans lo0 ni les adresses locales fe80.
pub fn lire_interfaces() -> BTreeMap<String, Vec<String>> {
    let mut sortie: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut liste: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY : getifaddrs remplit une liste chaînée libérée par freeifaddrs ; chaque nœud est lu avant.
    unsafe {
        if libc::getifaddrs(&mut liste) != 0 {
            return sortie;
        }
        let mut a = liste;
        while !a.is_null() {
            let i = &*a;
            a = i.ifa_next;
            if i.ifa_addr.is_null() || i.ifa_flags & libc::IFF_UP as u32 == 0 {
                continue;
            }
            let nom = std::ffi::CStr::from_ptr(i.ifa_name).to_string_lossy().into_owned();
            let adresse = match (*i.ifa_addr).sa_family as i32 {
                libc::AF_INET => {
                    let s = &*(i.ifa_addr as *const libc::sockaddr_in);
                    std::net::IpAddr::from(std::net::Ipv4Addr::from(u32::from_be(s.sin_addr.s_addr)))
                }
                libc::AF_INET6 => {
                    let s = &*(i.ifa_addr as *const libc::sockaddr_in6);
                    std::net::IpAddr::from(std::net::Ipv6Addr::from(s.sin6_addr.s6_addr))
                }
                _ => continue,
            };
            if let Some(texte) = adresse_gardee(&nom, adresse) {
                sortie.entry(nom).or_default().push(texte);
            }
        }
        libc::freeifaddrs(liste);
    }
    sortie
}

fn adresse_gardee(nom: &str, a: std::net::IpAddr) -> Option<String> {
    if nom == "lo0" || a.is_loopback() {
        return None;
    }
    if let std::net::IpAddr::V6(v6) = a
        && (v6.segments()[0] & 0xffc0) == 0xfe80
    {
        return None;
    }
    Some(a.to_string())
}

/// Place libre et totale (Mo) du volume qui contient ce dossier.
pub fn lire_stockage(dossier: &str) -> Option<(u64, u64)> {
    let c = std::ffi::CString::new(dossier).ok()?;
    // SAFETY : statfs écrit dans la structure fournie, lue seulement s'il réussit.
    unsafe {
        let mut s: libc::statfs = std::mem::zeroed();
        if libc::statfs(c.as_ptr(), &mut s) != 0 {
            return None;
        }
        let bloc = s.f_bsize as u64;
        Some((s.f_bavail as u64 * bloc / 1_048_576, s.f_blocks as u64 * bloc / 1_048_576))
    }
}

/// Identifiant matériel (iPhone17,1). Dans le simulateur, celui du modèle simulé.
pub fn lire_modele() -> String {
    if let Ok(m) = std::env::var("SIMULATOR_MODEL_IDENTIFIER") {
        return m;
    }
    // SAFETY : uname remplit la structure fournie.
    unsafe {
        let mut u: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut u) != 0 {
            return String::new();
        }
        std::ffi::CStr::from_ptr(u.machine.as_ptr()).to_string_lossy().into_owned()
    }
}

/// WDA écoute-t-il sur le port 8100 de l'iPhone ? (une connexion, aussitôt refermée)
pub fn wda_ecoute() -> bool {
    std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], 8100)), std::time::Duration::from_millis(150)).is_ok()
}

/// L'app a-t-elle été lancée par XCTest (WDA, donc la ferme) ? Les variables que posent Xcode, devicectl et
/// idevice au lancement du runner.
pub fn mode_test(env: impl Fn(&str) -> Option<String>) -> bool {
    ["XCTestSessionIdentifier", "XCTestBundlePath", "XCTestConfigurationFilePath"].iter().any(|k| env(k).is_some_and(|v| !v.is_empty()))
}

#[cfg(test)]
mod essais {
    use super::*;

    fn etat(interfaces: &[(&str, &[&str])]) -> Etat {
        Etat {
            interfaces: interfaces.iter().map(|(n, a)| (n.to_string(), a.iter().map(|x| x.to_string()).collect())).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn reseau_principal() {
        assert_eq!(etat(&[("en0", &["192.168.1.20"]), ("pdp_ip0", &["10.1.2.3"])]).reseau(), Reseau::Wifi);
        assert_eq!(etat(&[("en0", &[]), ("pdp_ip0", &["10.1.2.3"])]).reseau(), Reseau::Cellulaire);
        assert_eq!(etat(&[("en2", &["169.254.3.1"])]).reseau(), Reseau::Filaire);
        assert_eq!(etat(&[("utun0", &[])]).reseau(), Reseau::Aucun);
        let e = etat(&[("en0", &["2a01:e0a::1", "192.168.1.20"])]);
        assert_eq!(e.adresse(), Some("192.168.1.20"), "IPv4 d'abord");
        assert_eq!(etat(&[]).adresse(), None);
    }

    #[test]
    fn vpn_et_partage() {
        let e = etat(&[("en0", &["192.168.1.20"]), ("utun0", &[]), ("utun4", &["10.8.0.2"]), ("bridge100", &["172.20.10.1"])]);
        assert_eq!(e.vpn(), ["utun4"], "les utun sans adresse routable ne sont pas des VPN");
        assert!(e.partage_connexion());
        assert!(!etat(&[("en0", &["192.168.1.20"])]).partage_connexion());
    }

    #[test]
    fn vpn_selon_ios() {
        // cellulaire avec les tunnels de l'opérateur et d'Apple, aucun VPN lancé
        let mut e = etat(&[("pdp_ip0", &["10.142.142.74"]), ("ipsec2", &["2a01:cb08::1"]), ("utun3", &["fd00::5"])]);
        e.vpn_systeme = Some(vec!["pdp_ip0".into()]);
        assert!(e.vpn().is_empty()); // tunnels d'iOS : pas un VPN
        e.vpn_systeme = Some(vec!["pdp_ip0".into(), "utun3".into(), "utun3".into()]);
        assert_eq!(e.vpn(), ["utun3"]);
    }

    #[test]
    fn adresses_ecartees() {
        assert_eq!(adresse_gardee("en0", "fe80::1".parse().unwrap()), None);
        assert_eq!(adresse_gardee("lo0", "10.0.0.1".parse().unwrap()), None);
        assert_eq!(adresse_gardee("en0", "127.0.0.1".parse().unwrap()), None);
        assert_eq!(adresse_gardee("en0", "2a01:e0a::1".parse().unwrap()).as_deref(), Some("2a01:e0a::1"));
        // la lecture réelle ne rend jamais lo0
        assert!(!lire_interfaces().contains_key("lo0"));
    }

    #[test]
    fn genres() {
        for (n, g) in [("en0", "wifi"), ("pdp_ip1", "cellulaire"), ("bridge100", "partage"), ("utun3", "tunnel"), ("ipsec0", "tunnel"), ("en2", "filaire"), ("awdl0", "autre")] {
            assert_eq!(genre(n), g, "{n}");
        }
    }

    #[test]
    fn lancement_par_xctest() {
        let env = |v: &'static [(&'static str, &'static str)]| move |k: &str| v.iter().find(|(a, _)| *a == k).map(|(_, b)| b.to_string());
        assert!(mode_test(env(&[("XCTestSessionIdentifier", "ABC")])));
        assert!(mode_test(env(&[("XCTestConfigurationFilePath", ""), ("XCTestBundlePath", "/x/PlugIns/W.xctest")])));
        assert!(!mode_test(env(&[("XCTestConfigurationFilePath", "")])), "vide (iOS 17+) : pas une preuve seule");
        assert!(!mode_test(env(&[])));
    }

    #[test]
    fn stockage_et_modele() {
        let (libre, total) = lire_stockage("/").unwrap();
        assert!(total > 0 && libre <= total);
        assert!(!lire_modele().is_empty());
    }
}
