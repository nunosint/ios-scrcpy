//! Tri des paquets IP de l'iPhone avant la pile TCP. Ce tri décide de tout ce qui peut sortir : seul le TCP continue
//! (vers le proxy), le DNS reçoit une réponse faite ici, tout le reste s'arrête là.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const ICMP: u8 = 1;
const TCP: u8 = 6;
const UDP: u8 = 17;
const ICMP6: u8 = 58;

#[derive(Debug, PartialEq, Eq)]
pub enum Tri<'a> {
    Tcp,
    /// Question DNS, quel que soit le serveur visé (celui du tunnel ou un autre codé en dur dans une app)
    Dns(Udp<'a>),
    /// UDP refusé : réponse « port injoignable », pour que l'app repasse tout de suite en TCP
    Refus(Vec<u8>),
    Jeter,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Udp<'a> {
    pub source: (IpAddr, u16),
    pub cible: (IpAddr, u16),
    pub donnees: &'a [u8],
}

struct Entete<'a> {
    source: IpAddr,
    cible: IpAddr,
    protocole: u8,
    corps: &'a [u8],
    fragment: bool,
}

fn entete(p: &[u8]) -> Option<Entete<'_>> {
    match p.first()? >> 4 {
        4 => {
            let long = usize::from(p[0] & 15) * 4;
            let total = usize::from(u16::from_be_bytes([*p.get(2)?, *p.get(3)?]));
            if long < 20 || total < long || p.len() < total {
                return None;
            }
            let adresse = |i: usize| IpAddr::V4(Ipv4Addr::new(p[i], p[i + 1], p[i + 2], p[i + 3]));
            let fragment = u16::from_be_bytes([p[6], p[7]]) & 0x3fff != 0;
            Some(Entete { source: adresse(12), cible: adresse(16), protocole: p[9], corps: &p[long..total], fragment })
        }
        6 => {
            let total = 40 + usize::from(u16::from_be_bytes([*p.get(4)?, *p.get(5)?]));
            if p.len() < total {
                return None;
            }
            let adresse = |i: usize| IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(&p[i..i + 16]).unwrap()));
            // un en-tête d'extension (rare) n'est ni TCP ni UDP : jeté
            Some(Entete { source: adresse(8), cible: adresse(24), protocole: p[6], corps: &p[40..total], fragment: false })
        }
        _ => None,
    }
}

pub fn trier(p: &[u8]) -> Tri<'_> {
    let Some(e) = entete(p) else { return Tri::Jeter };
    if e.fragment {
        return Tri::Jeter;
    }
    match e.protocole {
        TCP => Tri::Tcp,
        UDP if e.corps.len() >= 8 => {
            let port = |i: usize| u16::from_be_bytes([e.corps[i], e.corps[i + 1]]);
            let long = usize::from(port(4));
            if port(2) == 53 && (8..=e.corps.len()).contains(&long) {
                return Tri::Dns(Udp { source: (e.source, port(0)), cible: (e.cible, port(2)), donnees: &e.corps[8..long] });
            }
            if e.cible.is_multicast() || e.cible == IpAddr::V4(Ipv4Addr::BROADCAST) {
                return Tri::Jeter;
            }
            injoignable(p, &e).map_or(Tri::Jeter, Tri::Refus)
        }
        _ => Tri::Jeter,
    }
}

fn somme(mut s: u32, octets: &[u8]) -> u32 {
    for d in octets.chunks(2) {
        s += u32::from(u16::from_be_bytes([d[0], d.get(1).copied().unwrap_or(0)]));
    }
    s
}

fn replier(mut s: u32) -> u16 {
    while s >> 16 != 0 {
        s = (s & 0xffff) + (s >> 16);
    }
    !(s as u16)
}

fn pseudo(source: IpAddr, cible: IpAddr, protocole: u8, long: usize) -> u32 {
    let s = match (source, cible) {
        (IpAddr::V4(a), IpAddr::V4(b)) => somme(somme(0, &a.octets()), &b.octets()),
        (IpAddr::V6(a), IpAddr::V6(b)) => somme(somme(0, &a.octets()), &b.octets()),
        _ => 0,
    };
    s + u32::from(protocole) + long as u32
}

fn emballer(source: IpAddr, cible: IpAddr, protocole: u8, corps: &[u8]) -> Option<Vec<u8>> {
    let mut p;
    match (source, cible) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            let total = u16::try_from(20 + corps.len()).ok()?;
            p = vec![0x45, 0, 0, 0, 0, 0, 0x40, 0, 64, protocole, 0, 0];
            p[2..4].copy_from_slice(&total.to_be_bytes());
            p.extend(a.octets());
            p.extend(b.octets());
            let c = replier(somme(0, &p));
            p[10..12].copy_from_slice(&c.to_be_bytes());
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            p = vec![0x60, 0, 0, 0, 0, 0, protocole, 64];
            p[4..6].copy_from_slice(&u16::try_from(corps.len()).ok()?.to_be_bytes());
            p.extend(a.octets());
            p.extend(b.octets());
        }
        _ => return None,
    }
    p.extend_from_slice(corps);
    Some(p)
}

/// La réponse à un paquet UDP, dans l'autre sens.
pub fn repondre_udp(u: &Udp, donnees: &[u8]) -> Option<Vec<u8>> {
    let long = u16::try_from(8 + donnees.len()).ok()?;
    let mut c = Vec::with_capacity(long.into());
    c.extend(u.cible.1.to_be_bytes());
    c.extend(u.source.1.to_be_bytes());
    c.extend(long.to_be_bytes());
    c.extend([0, 0]);
    c.extend_from_slice(donnees);
    let s = match replier(somme(pseudo(u.cible.0, u.source.0, UDP, c.len()), &c)) {
        0 => 0xffff,
        s => s,
    };
    c[6..8].copy_from_slice(&s.to_be_bytes());
    emballer(u.cible.0, u.source.0, UDP, &c)
}

fn injoignable(p: &[u8], e: &Entete) -> Option<Vec<u8>> {
    let v4 = e.source.is_ipv4();
    // l'en-tête d'origine et ses 8 premiers octets : de quoi retrouver la prise de l'app
    let extrait = &p[..p.len().min(if v4 { usize::from(p[0] & 15) * 4 + 8 } else { 48 })];
    let mut c = if v4 { vec![3, 3, 0, 0, 0, 0, 0, 0] } else { vec![1, 4, 0, 0, 0, 0, 0, 0] };
    c.extend_from_slice(extrait);
    let debut = if v4 { 0 } else { pseudo(e.cible, e.source, ICMP6, c.len()) };
    let s = replier(somme(debut, &c));
    c[2..4].copy_from_slice(&s.to_be_bytes());
    emballer(e.cible, e.source, if v4 { ICMP } else { ICMP6 }, &c)
}

#[cfg(test)]
pub(crate) fn udp_pour_essai(source: (IpAddr, u16), cible: (IpAddr, u16), donnees: &[u8]) -> Vec<u8> {
    repondre_udp(&Udp { source: cible, cible: source, donnees: &[] }, donnees).unwrap()
}

#[cfg(test)]
mod essais {
    use super::*;

    fn a(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn dns_vers_nimporte_quel_serveur() {
        for (s, c) in [("10.77.0.2", "8.8.8.8"), ("fd77::2", "2001:4860:4860::8888")] {
            let p = udp_pour_essai((a(s), 5000), (a(c), 53), b"question");
            let Tri::Dns(u) = trier(&p) else { panic!("{:?}", trier(&p)) };
            assert_eq!((u.source, u.cible, u.donnees), ((a(s), 5000), (a(c), 53), &b"question"[..]));
            let r = repondre_udp(&u, b"reponse").unwrap();
            let e = entete(&r).unwrap();
            assert_eq!((e.source, e.cible), (a(c), a(s)));
            assert_eq!(replier(somme(pseudo(e.source, e.cible, UDP, e.corps.len()), e.corps)), 0, "somme UDP juste");
        }
    }

    #[test]
    fn udp_refuse_et_dit() {
        for (s, c, proto, types) in [("10.77.0.2", "1.1.1.1", ICMP, [3, 3]), ("fd77::2", "2606:4700::1111", ICMP6, [1, 4])] {
            let p = udp_pour_essai((a(s), 5000), (a(c), 443), &[7; 1200]);
            let Tri::Refus(r) = trier(&p) else { panic!() };
            let e = entete(&r).unwrap();
            assert_eq!((e.source, e.cible, e.protocole), (a(c), a(s), proto));
            assert_eq!(e.corps[..2], types);
            let debut = if proto == ICMP { 0 } else { pseudo(e.source, e.cible, ICMP6, e.corps.len()) };
            assert_eq!(replier(somme(debut, e.corps)), 0, "somme ICMP juste");
        }
    }

    #[test]
    fn le_reste_est_jete() {
        assert_eq!(trier(&[]), Tri::Jeter);
        assert_eq!(trier(&[0x45, 0, 0]), Tri::Jeter);
        assert_eq!(trier(&[0x60; 12]), Tri::Jeter);
        let ping = emballer(a("10.77.0.2"), a("1.1.1.1"), ICMP, &[8, 0, 0, 0]).unwrap();
        assert_eq!(trier(&ping), Tri::Jeter);
        let esp = emballer(a("10.77.0.2"), a("1.1.1.1"), 50, &[0; 40]).unwrap();
        assert_eq!(trier(&esp), Tri::Jeter);
        let mdns = udp_pour_essai((a("10.77.0.2"), 5353), (a("224.0.0.251"), 5353), b"x");
        assert_eq!(trier(&mdns), Tri::Jeter);
        let mut coupe = udp_pour_essai((a("10.77.0.2"), 1), (a("1.1.1.1"), 53), b"x");
        coupe[6] = 0x20; // premier fragment
        assert_eq!(trier(&coupe), Tri::Jeter);
    }
}
