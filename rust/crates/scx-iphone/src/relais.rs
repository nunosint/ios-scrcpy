//! Proxy 4G : un serveur SOCKS5 dans l'app ios-scrcpy (avec ou sans WDA), qui sort uniquement par la puce cellulaire de l'iPhone,
//! même quand le Wi-Fi est connecté. Il n'écoute que sur la boucle locale (port 9200) : la ferme le joint par le câble
//! (usbmux), rien d'autre sur le réseau ne peut s'en servir. Pas de partage de connexion, pas de pilote réseau.
//!
//! Sans réseau cellulaire, la connexion est refusée : jamais de repli sur le Wi-Fi, qui donnerait une autre adresse IP.

use std::ffi::{CStr, CString, c_char, c_void};
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub const PORT: u16 = 9200;
const CONNEXIONS_MAX: usize = 300;
const ATTENTE: Duration = Duration::from_secs(12);
/// Une connexion sans un octet dans les deux sens pendant ce temps est fermée.
const INACTIVITE: Duration = Duration::from_secs(600);

// Réponses SOCKS5
const OK: u8 = 0;
const ECHEC: u8 = 1;
const RESEAU: u8 = 3;
const HOTE: u8 = 4;
const REFUS: u8 = 5;
const COMMANDE: u8 = 7;
const ADRESSE: u8 = 8;

#[derive(Debug, PartialEq, Eq)]
pub enum Cible {
    Ip(IpAddr),
    Nom(String),
}

/// Écoute sur la boucle locale ; `interface` donne la carte de sortie à chaque connexion.
pub fn servir(ecoute: TcpListener, interface: fn() -> Option<u32>) {
    static EN_COURS: AtomicUsize = AtomicUsize::new(0);
    let mut echecs = 0;
    for client in ecoute.incoming() {
        let Ok(client) = client else {
            // iOS ferme l'écoute d'une app qu'il endort : au réveil, demarrer() la rouvre
            echecs += 1;
            if echecs > 5 {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        echecs = 0;
        if EN_COURS.load(Ordering::Relaxed) >= CONNEXIONS_MAX {
            continue;
        }
        EN_COURS.fetch_add(1, Ordering::Relaxed);
        let lance = std::thread::Builder::new().name("scx-4g".into()).stack_size(256 * 1024).spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| traiter(client, interface)));
            EN_COURS.fetch_sub(1, Ordering::Relaxed);
        });
        if lance.is_err() {
            EN_COURS.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// Démarre le proxy 4G dans son fil.
pub fn demarrer() {
    let _ = std::thread::Builder::new().name("scx-4g-ecoute".into()).spawn(|| {
        // l'ancien processus de l'app peut encore tenir le port quelques instants (relance par la ferme)
        loop {
            if let Ok(e) = TcpListener::bind((Ipv4Addr::LOCALHOST, PORT)) {
                servir(e, cellulaire);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

/// La carte des données cellulaires : le premier pdp_ip* monté qui a une vraie adresse (pdp_ip0 sur iPhone ; les
/// suivants servent aux appels).
pub fn cellulaire() -> Option<u32> {
    let mut liste: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY : getifaddrs remplit une liste chaînée valide jusqu'à freeifaddrs.
    unsafe {
        if libc::getifaddrs(&mut liste) != 0 {
            return None;
        }
        let mut mieux: Option<String> = None;
        let mut a = liste;
        while !a.is_null() {
            let i = &*a;
            a = i.ifa_next;
            if i.ifa_addr.is_null() || i.ifa_flags & libc::IFF_UP as u32 == 0 {
                continue;
            }
            let nom = CStr::from_ptr(i.ifa_name).to_string_lossy().into_owned();
            let vraie = match i32::from((*i.ifa_addr).sa_family) {
                libc::AF_INET => true,
                libc::AF_INET6 => (*i.ifa_addr.cast::<libc::sockaddr_in6>()).sin6_addr.s6_addr[0] & 0xe0 == 0x20,
                _ => false,
            };
            if nom.starts_with("pdp_ip") && vraie && mieux.as_ref().is_none_or(|m| nom < *m) {
                mieux = Some(nom);
            }
        }
        libc::freeifaddrs(liste);
        let n = libc::if_nametoindex(CString::new(mieux?).ok()?.as_ptr());
        (n != 0).then_some(n)
    }
}

/// Poignée de main SOCKS5 (sans mot de passe : la boucle locale seulement) ; rend la cible, ou le code de refus.
fn lire_demande(c: &mut (impl Read + Write)) -> Result<std::result::Result<(Cible, u16), u8>> {
    let mut t = [0u8; 2];
    c.read_exact(&mut t)?;
    if t[0] != 5 {
        return Err(Error::new(ErrorKind::InvalidData, "pas du SOCKS5"));
    }
    let mut methodes = vec![0u8; t[1] as usize];
    c.read_exact(&mut methodes)?;
    if !methodes.contains(&0) {
        c.write_all(&[5, 0xff])?;
        return Err(Error::new(ErrorKind::InvalidData, "méthode SOCKS5"));
    }
    c.write_all(&[5, 0])?;
    let mut d = [0u8; 4];
    c.read_exact(&mut d)?;
    let cible = match d[3] {
        1 => {
            let mut b = [0u8; 4];
            c.read_exact(&mut b)?;
            Cible::Ip(Ipv4Addr::from(b).into())
        }
        4 => {
            let mut b = [0u8; 16];
            c.read_exact(&mut b)?;
            Cible::Ip(Ipv6Addr::from(b).into())
        }
        3 => {
            let mut n = [0u8; 1];
            c.read_exact(&mut n)?;
            let mut b = vec![0u8; n[0] as usize];
            c.read_exact(&mut b)?;
            let nom = String::from_utf8(b).map_err(|_| Error::new(ErrorKind::InvalidData, "nom d'hôte"))?;
            match nom.parse::<IpAddr>() {
                Ok(ip) => Cible::Ip(ip),
                Err(_) => Cible::Nom(nom),
            }
        }
        _ => return Ok(Err(ADRESSE)),
    };
    let mut p = [0u8; 2];
    c.read_exact(&mut p)?;
    if d[1] != 1 {
        return Ok(Err(COMMANDE));
    }
    Ok(Ok((cible, u16::from_be_bytes(p))))
}

/// Destinations refusées : l'iPhone lui-même (WDA et ce proxy écoutent sur sa boucle locale).
fn interdite(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.is_loopback() || a.is_unspecified() || a.is_link_local(),
        IpAddr::V6(a) => {
            a.is_loopback() || a.is_unspecified() || a.segments()[0] & 0xffc0 == 0xfe80 || a.to_ipv4_mapped().is_some_and(|v| interdite(&v.into()))
        }
    }
}

fn traiter(mut client: TcpStream, interface: fn() -> Option<u32>) -> Result<()> {
    client.set_nodelay(true)?;
    client.set_read_timeout(Some(ATTENTE))?;
    client.set_write_timeout(Some(ATTENTE))?;
    let repondre = |c: &mut TcpStream, code: u8| c.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]);
    let (cible, port) = match lire_demande(&mut client)? {
        Ok(x) => x,
        Err(code) => return repondre(&mut client, code),
    };
    let Some(carte) = interface() else { return repondre(&mut client, RESEAU) };
    let adresses = match cible {
        Cible::Ip(ip) => vec![ip],
        // IPv4 d'abord : c'est l'adresse qu'on attend d'un proxy ; IPv6 si l'hôte n'a que ça
        Cible::Nom(n) => match resoudre(&n, carte, false) {
            v if v.is_empty() => resoudre(&n, carte, true),
            v => v,
        },
    };
    let mut code = HOTE;
    for ip in adresses.into_iter().filter(|ip| !interdite(ip)).take(3) {
        match connecter(SocketAddr::new(ip, port), carte) {
            Ok(serveur) => {
                repondre(&mut client, OK)?;
                return relayer(&client, &serveur);
            }
            Err(e) => {
                code = match e.kind() {
                    ErrorKind::ConnectionRefused => REFUS,
                    ErrorKind::NetworkUnreachable | ErrorKind::NetworkDown => RESEAU,
                    ErrorKind::TimedOut | ErrorKind::HostUnreachable => HOTE,
                    _ => ECHEC,
                }
            }
        }
    }
    repondre(&mut client, code)
}

/// Connexion attachée à la carte `carte` (IP_BOUND_IF) : le système ne peut pas la faire passer ailleurs.
fn connecter(a: SocketAddr, carte: u32) -> Result<TcpStream> {
    let (famille, niveau, option) = match a {
        SocketAddr::V4(_) => (libc::AF_INET, libc::IPPROTO_IP, libc::IP_BOUND_IF),
        SocketAddr::V6(_) => (libc::AF_INET6, libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF),
    };
    // SAFETY : prise créée ici, rendue aussitôt à un TcpStream qui la fermera ; tailles exactes des structures.
    unsafe {
        let fd = libc::socket(famille, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return Err(Error::last_os_error());
        }
        let s = TcpStream::from_raw_fd(fd);
        let un: libc::c_int = 1;
        libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_NOSIGPIPE, (&raw const un).cast(), 4);
        if libc::setsockopt(fd, niveau, option, (&raw const carte).cast(), 4) != 0 {
            return Err(Error::last_os_error());
        }
        s.set_nonblocking(true)?;
        s.set_nodelay(true)?;
        let r = match a {
            SocketAddr::V4(v) => {
                let mut d: libc::sockaddr_in = std::mem::zeroed();
                d.sin_len = size_of::<libc::sockaddr_in>() as u8;
                d.sin_family = libc::AF_INET as u8;
                d.sin_port = v.port().to_be();
                d.sin_addr.s_addr = u32::from_ne_bytes(v.ip().octets());
                libc::connect(fd, (&raw const d).cast(), size_of_val(&d) as u32)
            }
            SocketAddr::V6(v) => {
                let mut d: libc::sockaddr_in6 = std::mem::zeroed();
                d.sin6_len = size_of::<libc::sockaddr_in6>() as u8;
                d.sin6_family = libc::AF_INET6 as u8;
                d.sin6_port = v.port().to_be();
                d.sin6_addr.s6_addr = v.ip().octets();
                libc::connect(fd, (&raw const d).cast(), size_of_val(&d) as u32)
            }
        };
        if r != 0 {
            let e = Error::last_os_error();
            if e.raw_os_error() != Some(libc::EINPROGRESS) {
                return Err(e);
            }
            let mut p = [libc::pollfd { fd, events: libc::POLLOUT, revents: 0 }];
            if attendre(&mut p, ATTENTE)? == 0 {
                return Err(ErrorKind::TimedOut.into());
            }
            if let Some(e) = s.take_error()? {
                return Err(e);
            }
        }
        Ok(s)
    }
}

fn attendre(p: &mut [libc::pollfd], duree: Duration) -> Result<i32> {
    loop {
        // SAFETY : tableau de pollfd valide pendant l'appel.
        let n = unsafe { libc::poll(p.as_mut_ptr(), p.len() as libc::nfds_t, duree.as_millis() as i32) };
        if n >= 0 {
            return Ok(n);
        }
        let e = Error::last_os_error();
        if e.kind() != ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// Un sens du relais : ce qui a été lu et pas encore écrit.
struct Sens {
    tampon: Vec<u8>,
    debut: usize,
    fin: usize,
    lu_fini: bool,
    ferme: bool,
}

impl Sens {
    fn new() -> Self {
        Self { tampon: vec![0; 64 * 1024], debut: 0, fin: 0, lu_fini: false, ferme: false }
    }
    fn vide(&self) -> bool {
        self.debut == self.fin
    }
    fn lire(&mut self, mut de: &TcpStream) -> Result<()> {
        match de.read(&mut self.tampon) {
            Ok(0) => self.lu_fini = true,
            Ok(n) => (self.debut, self.fin) = (0, n),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
            Err(e) => return Err(e),
        }
        Ok(())
    }
    fn ecrire(&mut self, mut vers: &TcpStream) -> Result<()> {
        while !self.vide() {
            match vers.write(&self.tampon[self.debut..self.fin]) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => self.debut += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            }
        }
        if self.lu_fini && !self.ferme {
            self.ferme = true;
            let _ = vers.shutdown(std::net::Shutdown::Write);
        }
        Ok(())
    }
}

/// Copie dans les deux sens jusqu'à la fin des deux (une moitié peut se fermer avant l'autre).
fn relayer(a: &TcpStream, b: &TcpStream) -> Result<()> {
    a.set_nonblocking(true)?;
    b.set_nonblocking(true)?;
    let (mut ab, mut ba) = (Sens::new(), Sens::new());
    while !(ab.ferme && ba.ferme) {
        let besoins = |entree: &Sens, sortie: &Sens| {
            (if !entree.lu_fini && entree.vide() { libc::POLLIN } else { 0 }) | (if sortie.vide() { 0 } else { libc::POLLOUT })
        };
        let (ea, eb) = (besoins(&ab, &ba), besoins(&ba, &ab));
        // une prise dont on n'attend rien est retirée (fd négatif) : sinon sa fermeture ferait tourner la boucle à vide
        let prise = |s: &TcpStream, e| libc::pollfd { fd: if e == 0 { -1 } else { s.as_raw_fd() }, events: e, revents: 0 };
        let mut p = [prise(a, ea), prise(b, eb)];
        if attendre(&mut p, INACTIVITE)? == 0 {
            return Err(ErrorKind::TimedOut.into());
        }
        if p[0].revents != 0 && ea & libc::POLLIN != 0 {
            ab.lire(a)?;
        }
        if p[1].revents != 0 && eb & libc::POLLIN != 0 {
            ba.lire(b)?;
        }
        ab.ecrire(b)?;
        ba.ecrire(a)?;
    }
    Ok(())
}

// Résolution de noms par la carte choisie (dns_sd, dans libSystem) : getaddrinfo demanderait au DNS du Wi-Fi.
type Reponse = extern "C" fn(*mut c_void, u32, u32, i32, *const c_char, *const libc::sockaddr, u32, *mut c_void);
unsafe extern "C" {
    fn DNSServiceGetAddrInfo(r: *mut *mut c_void, drapeaux: u32, carte: u32, protocole: u32, nom: *const c_char, f: Reponse, ctx: *mut c_void) -> i32;
    fn DNSServiceRefSockFD(r: *mut c_void) -> i32;
    fn DNSServiceProcessResult(r: *mut c_void) -> i32;
    fn DNSServiceRefDeallocate(r: *mut c_void);
}
const INTERMEDIAIRES: u32 = 0x1000;
const ENCORE: u32 = 1;

#[derive(Default)]
struct Noms {
    adresses: Vec<IpAddr>,
    fini: bool,
}

extern "C" fn recu(_r: *mut c_void, drapeaux: u32, _carte: u32, erreur: i32, _nom: *const c_char, a: *const libc::sockaddr, _ttl: u32, ctx: *mut c_void) {
    // SAFETY : ctx est le `Noms` de resoudre, vivant tant que la demande l'est ; l'adresse est valide pendant l'appel.
    unsafe {
        let n = &mut *ctx.cast::<Noms>();
        if erreur == 0 && !a.is_null() {
            match i32::from((*a).sa_family) {
                libc::AF_INET => n.adresses.push(Ipv4Addr::from((*a.cast::<libc::sockaddr_in>()).sin_addr.s_addr.to_ne_bytes()).into()),
                libc::AF_INET6 => n.adresses.push(Ipv6Addr::from((*a.cast::<libc::sockaddr_in6>()).sin6_addr.s6_addr).into()),
                _ => {}
            }
        }
        n.fini = drapeaux & ENCORE == 0;
    }
}

pub fn resoudre(nom: &str, carte: u32, v6: bool) -> Vec<IpAddr> {
    let Ok(nom) = CString::new(nom) else { return Vec::new() };
    let mut noms = Noms::default();
    let mut r: *mut c_void = std::ptr::null_mut();
    let fin = Instant::now() + Duration::from_secs(6);
    // SAFETY : demande libérée avant la sortie ; `noms` ne bouge pas tant qu'elle vit.
    unsafe {
        if DNSServiceGetAddrInfo(&mut r, INTERMEDIAIRES, carte, if v6 { 2 } else { 1 }, nom.as_ptr(), recu, (&raw mut noms).cast()) != 0 {
            return Vec::new();
        }
        let fd = DNSServiceRefSockFD(r);
        while !(&raw const noms.fini).read() {
            let reste = fin.saturating_duration_since(Instant::now());
            let mut p = [libc::pollfd { fd, events: libc::POLLIN, revents: 0 }];
            if reste.is_zero() || !attendre(&mut p, reste).is_ok_and(|n| n > 0) || DNSServiceProcessResult(r) != 0 {
                break;
            }
        }
        DNSServiceRefDeallocate(r);
    }
    noms.adresses
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Faux(std::io::Cursor<Vec<u8>>, Vec<u8>);
    impl Read for Faux {
        fn read(&mut self, b: &mut [u8]) -> Result<usize> {
            self.0.read(b)
        }
    }
    impl Write for Faux {
        fn write(&mut self, b: &[u8]) -> Result<usize> {
            self.1.write(b)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }
    fn demande(o: &[u8]) -> (Result<std::result::Result<(Cible, u16), u8>>, Vec<u8>) {
        let mut f = Faux(std::io::Cursor::new(o.to_vec()), Vec::new());
        let r = lire_demande(&mut f);
        (r, f.1)
    }

    #[test]
    fn poignee_de_main() {
        let mut o = vec![5, 1, 0, 5, 1, 0, 3, 8];
        o.extend(b"apple.fr");
        o.extend([1, 187]);
        let (r, dit) = demande(&o);
        assert_eq!(r.unwrap(), Ok((Cible::Nom("apple.fr".into()), 443)));
        assert_eq!(dit, [5, 0]);
        assert_eq!(demande(&[5, 1, 0, 5, 1, 0, 1, 1, 2, 3, 4, 0, 80]).0.unwrap(), Ok((Cible::Ip([1, 2, 3, 4].into()), 80)));
        assert_eq!(demande(&[5, 1, 0, 5, 3, 0, 1, 1, 2, 3, 4, 0, 80]).0.unwrap(), Err(COMMANDE), "UDP : pas encore");
        assert!(demande(b"GET / HTTP/1.1\r\n").0.is_err());
        assert_eq!(demande(&[5, 1, 2]).1, [5, 0xff], "mot de passe exigé par le client : refusé ici");
    }

    #[test]
    fn jamais_l_iphone_lui_meme() {
        for a in ["127.0.0.1", "0.0.0.0", "169.254.1.1", "::1", "fe80::1", "::ffff:127.0.0.1"] {
            assert!(interdite(&a.parse().unwrap()), "{a}");
        }
        for a in ["1.1.1.1", "2606:4700::1111"] {
            assert!(!interdite(&a.parse().unwrap()), "{a}");
        }
    }

    fn aucune() -> Option<u32> {
        None
    }
    fn boucle() -> Option<u32> {
        // SAFETY : nom C constant.
        Some(unsafe { libc::if_nametoindex(c"lo0".as_ptr()) })
    }
    fn lancer(i: fn() -> Option<u32>) -> TcpStream {
        let e = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = e.local_addr().unwrap();
        std::thread::spawn(move || servir(e, i));
        TcpStream::connect(a).unwrap()
    }

    #[test]
    fn sans_cellulaire_refuse() {
        let mut c = lancer(aucune);
        c.write_all(&[5, 1, 0, 5, 1, 0, 1, 1, 1, 1, 1, 0, 80]).unwrap();
        let mut r = [0u8; 12];
        c.read_exact(&mut r).unwrap();
        assert_eq!(r[..4], [5, 0, 5, RESEAU]);
    }

    #[test]
    fn relais_complet_et_demi_fermeture() {
        let e = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = e.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = e.accept().unwrap();
            let mut tout = Vec::new();
            s.read_to_end(&mut tout).unwrap(); // la fin du client arrive avant la réponse
            s.write_all(&tout).unwrap();
        });
        let entree = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(entree.local_addr().unwrap()).unwrap();
        let (cote, _) = entree.accept().unwrap();
        std::thread::spawn(move || relayer(&cote, &connecter(a, boucle().unwrap()).unwrap()));
        let envoi: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        let copie = envoi.clone();
        let mut ecrit = c.try_clone().unwrap();
        std::thread::spawn(move || {
            ecrit.write_all(&copie).unwrap();
            ecrit.shutdown(std::net::Shutdown::Write).unwrap();
        });
        let mut retour = Vec::new();
        c.read_to_end(&mut retour).unwrap();
        assert!(retour == envoi, "{} octets sur {}", retour.len(), envoi.len());
    }
}
