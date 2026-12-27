//! DNS sans rien envoyer : chaque nom reçoit une adresse inventée (198.18.0.0/15, réservée aux essais), et c'est le
//! proxy qui résout le vrai nom au moment de la connexion. Aucune question DNS ne quitte donc l'iPhone.

use std::collections::{HashMap, VecDeque};
use std::net::Ipv4Addr;

const BASE: u32 = u32::from_be_bytes([198, 18, 0, 0]);
const TAILLE: u32 = 1 << 17;
const NOMS_MAX: usize = 20_000;
const DUREE: u32 = 300;

const A: u16 = 1;
const PTR: u16 = 12;

#[derive(Default)]
pub struct Noms {
    par_ip: HashMap<u32, String>,
    par_nom: HashMap<String, u32>,
    ordre: VecDeque<u32>,
}

/// Adresse inventée par le tunnel ?
pub fn inventee(ip: Ipv4Addr) -> bool {
    (BASE..BASE + TAILLE).contains(&u32::from(ip))
}

/// FNV-1a : la même adresse pour le même nom après un redémarrage du tunnel (les apps gardent l'ancienne en mémoire).
fn empreinte(nom: &str) -> u32 {
    let h = nom.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, o| (h ^ u64::from(o)).wrapping_mul(0x100_0000_01b3));
    (h ^ (h >> 32)) as u32
}

impl Noms {
    pub fn adresse(&mut self, nom: &str) -> Ipv4Addr {
        if let Some(i) = self.par_nom.get(nom) {
            return Ipv4Addr::from(BASE + i);
        }
        if self.ordre.len() >= NOMS_MAX
            && let Some(vieux) = self.ordre.pop_front()
            && let Some(n) = self.par_ip.remove(&vieux)
        {
            self.par_nom.remove(&n);
        }
        // ni la première ni la dernière adresse de la plage
        let mut i = empreinte(nom) % (TAILLE - 2) + 1;
        while self.par_ip.contains_key(&i) {
            i = i % (TAILLE - 2) + 1;
        }
        self.par_ip.insert(i, nom.to_owned());
        self.par_nom.insert(nom.to_owned(), i);
        self.ordre.push_back(i);
        Ipv4Addr::from(BASE + i)
    }

    pub fn nom(&self, ip: Ipv4Addr) -> Option<&str> {
        self.par_ip.get(&u32::from(ip).checked_sub(BASE)?).map(String::as_str)
    }

    /// Répond à une question DNS. None : question illisible, à ignorer.
    pub fn repondre(&mut self, question: &[u8]) -> Option<Vec<u8>> {
        if question.len() < 12 || question[2] & 0x80 != 0 {
            return None;
        }
        let (nom, fin) = lire_nom(question, 12)?;
        let genre = u16::from_be_bytes([*question.get(fin)?, *question.get(fin + 1)?]);
        question.get(fin + 3)?;
        let connu = question[2] & 0x78 == 0 && !refuse(&nom) && genre != PTR;
        // réponse, récursion demandée recopiée et offerte ; NXDOMAIN (3) pour ce qu'on refuse
        let mut r = vec![question[0], question[1], 0x80 | (question[2] & 0x79), if connu { 0x80 } else { 0x83 }, 0, 1, 0, 0, 0, 0, 0, 0];
        r.extend_from_slice(&question[12..fin + 4]);
        // AAAA, HTTPS (65)… : réponse vide, l'app prend l'adresse IPv4
        if connu && genre == A {
            r[7] = 1;
            r.extend([0xc0, 12, 0, 1, 0, 1]);
            r.extend(DUREE.to_be_bytes());
            r.extend([0, 4]);
            r.extend(self.adresse(&nom).octets());
        }
        Some(r)
    }
}

fn lire_nom(q: &[u8], mut i: usize) -> Option<(String, usize)> {
    let mut nom = String::new();
    loop {
        let n = usize::from(*q.get(i)?);
        i += 1;
        if n == 0 {
            return Some((nom, i));
        }
        if n > 63 || nom.len() + n > 253 {
            return None;
        }
        let morceau = q.get(i..i + n)?;
        // rien qui puisse casser la ligne CONNECT envoyée au proxy
        if !morceau.iter().all(|o| o.is_ascii_alphanumeric() || matches!(o, b'-' | b'_')) {
            return None;
        }
        if !nom.is_empty() {
            nom.push('.');
        }
        nom.extend(morceau.iter().map(|o| char::from(o.to_ascii_lowercase())));
        i += n;
    }
}

/// Noms auxquels on répond « n'existe pas ».
fn refuse(nom: &str) -> bool {
    // Relais privé iCloud : il sortirait par une autre adresse que celle du proxy. Apple prévoit cette réponse pour le couper.
    const RELAIS: [&str; 5] = ["mask.icloud.com", "mask-h2.icloud.com", "mask-api.icloud.com", "mask-canary.icloud.com", "use-application-dns.net"];
    !nom.contains('.') || [".local", ".arpa", ".lan", ".home", ".internal"].iter().any(|f| nom.ends_with(f)) || RELAIS.contains(&nom)
}

#[cfg(test)]
pub(crate) fn question(nom: &str, genre: u16) -> Vec<u8> {
    let mut q = vec![0xab, 0xcd, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for m in nom.split('.') {
        q.push(m.len() as u8);
        q.extend(m.bytes());
    }
    q.push(0);
    q.extend(genre.to_be_bytes());
    q.extend([0, 1]);
    q
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn nom_vers_adresse_et_retour() {
        let mut n = Noms::default();
        let r = n.repondre(&question("Www.Exemple.fr", 1)).unwrap();
        let ip = Ipv4Addr::new(r[r.len() - 4], r[r.len() - 3], r[r.len() - 2], r[r.len() - 1]);
        assert!(inventee(ip));
        assert_eq!((r[0], r[1], r[3], r[7]), (0xab, 0xcd, 0x80, 1));
        assert_eq!(n.nom(ip), Some("www.exemple.fr"));
        assert_eq!(Noms::default().adresse("www.exemple.fr"), ip, "même adresse après un redémarrage");
        assert_eq!(n.nom(Ipv4Addr::new(1, 1, 1, 1)), None);
    }

    #[test]
    fn vide_ou_inexistant() {
        let mut n = Noms::default();
        for g in [28, 65, 16] {
            let r = n.repondre(&question("exemple.fr", g)).unwrap();
            assert_eq!((r[3], r[7]), (0x80, 0), "type {g} : réponse vide");
        }
        for x in ["mask.icloud.com", "mask-h2.icloud.com", "imprimante.local", "routeur", "1.0.0.127.in-addr.arpa"] {
            assert_eq!(n.repondre(&question(x, 1)).unwrap()[3], 0x83, "{x}");
        }
        assert!(n.repondre(b"court").is_none());
        assert!(n.repondre(&question("a b.fr", 1)).is_none(), "nom qui casserait la ligne CONNECT");
        assert!(n.repondre(&question("a\r\nx.fr", 1)).is_none());
        let coupee = question("exemple.fr", 1);
        for l in 0..coupee.len() {
            assert!(n.repondre(&coupee[..l]).is_none());
        }
    }

    #[test]
    fn plein_sans_melanger() {
        let mut n = Noms::default();
        for i in 0..NOMS_MAX + 500 {
            n.adresse(&format!("h{i}.fr"));
        }
        assert_eq!((n.par_ip.len(), n.par_nom.len(), n.ordre.len()), (NOMS_MAX, NOMS_MAX, NOMS_MAX));
        for i in 500..NOMS_MAX + 500 {
            let nom = format!("h{i}.fr");
            let ip = n.adresse(&nom);
            assert_eq!(n.nom(ip), Some(nom.as_str()));
        }
    }
}
