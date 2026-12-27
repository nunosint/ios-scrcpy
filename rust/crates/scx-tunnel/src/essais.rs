//! Un faux iPhone (pile smoltcp) parle au vrai moteur, avec un faux proxy sur la boucle locale.

use super::*;
use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr};
use std::collections::VecDeque;

type File = Arc<Mutex<VecDeque<Vec<u8>>>>;

struct Cable {
    vers_tel: File,
    moteur: Arc<Moteur>,
}
struct Recu(Vec<u8>);
struct Envoi(Arc<Moteur>);
impl RxToken for Recu {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}
impl TxToken for Envoi {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, n: usize, f: F) -> R {
        let mut p = vec![0; n];
        let r = f(&mut p);
        self.0.entrer(&p);
        r
    }
}
impl Device for Cable {
    type RxToken<'a> = Recu;
    type TxToken<'a> = Envoi;
    fn receive(&mut self, _: smoltcp::time::Instant) -> Option<(Recu, Envoi)> {
        Some((Recu(self.vers_tel.lock().unwrap().pop_front()?), Envoi(self.moteur.clone())))
    }
    fn transmit(&mut self, _: smoltcp::time::Instant) -> Option<Envoi> {
        Some(Envoi(self.moteur.clone()))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ip;
        c.max_transmission_unit = MTU.into();
        c
    }
}

struct Tel {
    moteur: Arc<Moteur>,
    vers_tel: File,
    garde: Arc<Mutex<Vec<String>>>,
    port: u16,
}

fn port_libre() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn tel(proxy: Value) -> Tel {
    let vers_tel = File::default();
    let garde: Arc<Mutex<Vec<String>>> = Arc::default();
    let (v, g) = (vers_tel.clone(), garde.clone());
    let port = port_libre();
    let moteur = Moteur::demarrer(
        &json!({"proxy": proxy, "jeton": "secret"}), port,
        Arc::new(move |p| v.lock().unwrap().push_back(p.to_vec())),
        Arc::new(move |c| { g.lock().unwrap().push(c.to_owned()); true }),
    );
    Tel { moteur: Arc::new(moteur), vers_tel, garde, port }
}

impl Tel {
    /// Comme une app : DNS, puis connexion, envoi, et lecture jusqu'à `attendu` octets ou la fermeture.
    fn resoudre(&self, nom: &str) -> Option<Ipv4Addr> {
        let q = crate::noms::question(nom, 1);
        self.moteur.entrer(&paquets::udp_pour_essai(("10.77.0.2".parse().unwrap(), 4000), ("8.8.8.8".parse().unwrap(), 53), &q));
        let r = self.vers_tel.lock().unwrap().pop_back()?;
        (r[20 + 8 + 7] == 1).then(|| Ipv4Addr::from(<[u8; 4]>::try_from(&r[r.len() - 4..]).unwrap()))
    }

    async fn echanger(&self, cible: IpAddr, port: u16, envoi: &[u8], attendu: usize) -> Vec<u8> {
        static LOCAL: AtomicUsize = AtomicUsize::new(40000);
        let mut cable = Cable { vers_tel: self.vers_tel.clone(), moteur: self.moteur.clone() };
        let t0 = Instant::now();
        let heure = || smoltcp::time::Instant::from_micros(t0.elapsed().as_micros() as i64);
        let mut carte = Interface::new(Config::new(HardwareAddress::Ip), &mut cable, heure());
        carte.update_ip_addrs(|a| {
            a.push(IpCidr::new(IpAddress::v4(10, 77, 0, 2), 32)).unwrap();
            a.push(IpCidr::new(IpAddress::v6(0xfd77, 0, 0, 0, 0, 0, 0, 2), 128)).unwrap();
        });
        carte.routes_mut().add_default_ipv4_route(smoltcp::wire::Ipv4Address::new(10, 77, 0, 1)).unwrap();
        carte.routes_mut().add_default_ipv6_route(smoltcp::wire::Ipv6Address::new(0xfd77, 0, 0, 0, 0, 0, 0, 1)).unwrap();
        let tampon = || tcp::SocketBuffer::new(vec![0; 256 * 1024]);
        let mut prises = SocketSet::new(vec![]);
        let h = prises.add(tcp::Socket::new(tampon(), tampon()));
        let local = LOCAL.fetch_add(1, Ordering::Relaxed) as u16;
        prises.get_mut::<tcp::Socket>(h).connect(carte.context(), (IpAddress::from(cible), port), local).unwrap();
        let (mut envoye, mut recu) = (0, Vec::new());
        while t0.elapsed() < Duration::from_secs(12) {
            carte.poll(heure(), &mut cable, &mut prises);
            let s = prises.get_mut::<tcp::Socket>(h);
            if s.can_send() && envoye < envoi.len() {
                envoye += s.send_slice(&envoi[envoye..]).unwrap();
            }
            while s.can_recv() {
                s.recv(|d| (recu.extend_from_slice(d), d.len()).into_retour()).unwrap();
            }
            let ouverte = s.may_recv() || matches!(s.state(), tcp::State::SynSent | tcp::State::SynReceived);
            if recu.len() >= attendu || !ouverte {
                s.abort();
                carte.poll(heure(), &mut cable, &mut prises);
                break;
            }
            tokio::time::sleep(Duration::from_micros(200)).await;
        }
        recu
    }

    async fn commander(&self, d: Value) -> Value {
        for _ in 0..50 {
            if let Ok(mut s) = tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await {
                s.write_all(format!("{d}\n").as_bytes()).await.unwrap();
                let mut r = String::new();
                s.read_to_string(&mut r).await.unwrap();
                return serde_json::from_str(&r).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("port des commandes fermé");
    }
}

trait Retour {
    fn into_retour(self) -> (usize, ());
}
impl Retour for ((), usize) {
    fn into_retour(self) -> (usize, ()) {
        (self.1, ())
    }
}

/// Faux proxy : note chaque CONNECT, renvoie en écho ce qu'il reçoit. 407 sans le bon mot de passe.
async fn faux_proxy() -> (Value, Arc<Mutex<Vec<String>>>) {
    let e = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = e.local_addr().unwrap().port();
    let vus: Arc<Mutex<Vec<String>>> = Arc::default();
    let v = vus.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = e.accept().await {
            let v = v.clone();
            tokio::spawn(async move {
                let mut r = BufReader::new(&mut s);
                let mut lignes = Vec::new();
                loop {
                    let mut l = String::new();
                    if r.read_line(&mut l).await.unwrap_or(0) == 0 || l == "\r\n" {
                        break;
                    }
                    lignes.push(l.trim().to_owned());
                }
                if lignes.is_empty() {
                    return;
                }
                let cible = lignes[0].split(' ').nth(1).unwrap_or_default().to_owned();
                // « u:mdp »
                if !lignes.iter().any(|l| l == "Proxy-Authorization: Basic dTptZHA=") {
                    let _ = s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n").await;
                    return;
                }
                v.lock().unwrap().push(cible.clone());
                if cible.starts_with("absent.fr") {
                    let _ = s.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                    return;
                }
                // la bienvenue du serveur collée à la réponse : elle ne doit pas se perdre
                s.write_all(b"HTTP/1.1 200 OK\r\nVia: essai\r\n\r\nsalut ").await.unwrap();
                let (mut l, mut e) = s.split();
                let _ = tokio::io::copy(&mut l, &mut e).await;
            });
        }
    });
    (json!({"hote": "127.0.0.1", "port": port, "utilisateur": "u", "mdp": "mdp"}), vus)
}

#[tokio::test(flavor = "multi_thread")]
async fn tout_passe_par_le_proxy_avec_son_nom() {
    let (proxy, vus) = faux_proxy().await;
    let t = tel(proxy);
    let ip = t.resoudre("exemple.fr").unwrap();
    assert_eq!(t.echanger(ip.into(), 443, b"bonjour", 13).await, b"salut bonjour");
    assert_eq!(t.echanger("93.184.216.34".parse().unwrap(), 80, b"a", 7).await, b"salut a");
    assert_eq!(t.echanger("2606:2800:220:1::1".parse().unwrap(), 443, b"b", 7).await, b"salut b");
    let vus: Vec<_> = vus.lock().unwrap().iter().filter(|c| !c.contains("cloudflare")).cloned().collect();
    assert_eq!(vus, ["exemple.fr:443", "93.184.216.34:80", "[2606:2800:220:1::1]:443"], "le nom part au proxy, jamais au DNS");
    let e = t.moteur.etat();
    assert_eq!((e["souci"].clone(), e["total"].clone()), (Value::Null, json!(3)));
    assert!(e["envoyes"].as_u64().unwrap() >= 9 && e["recus"].as_u64().unwrap() >= 9, "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn gros_transfert_intact() {
    let (proxy, _) = faux_proxy().await;
    let t = tel(proxy);
    let ip = t.resoudre("gros.fr").unwrap();
    let envoi: Vec<u8> = (0..3_000_000u32).map(|i| (i * 31 % 251) as u8).collect();
    let r = t.echanger(ip.into(), 443, &envoi, envoi.len() + 6).await;
    assert_eq!(r.len(), envoi.len() + 6);
    assert!(r[6..] == envoi[..], "contenu identique");
}

#[tokio::test(flavor = "multi_thread")]
async fn rien_ne_sort_sans_proxy_valable() {
    let (mut proxy, vus) = faux_proxy().await;
    // une vraie destination joignable d'ici : un repli en direct s'y verrait
    let temoin = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let touche = Arc::new(AtomicUsize::new(0));
    let (n, port) = (touche.clone(), temoin.local_addr().unwrap().port());
    tokio::spawn(async move {
        while temoin.accept().await.is_ok() {
            n.fetch_add(1, Ordering::Relaxed);
        }
    });
    proxy["mdp"] = json!("faux");
    let eteint = json!({"hote": "127.0.0.1", "port": port_libre()});
    for (p, dit) in [(proxy, "refusé"), (eteint, "injoignable"), (Value::Null, "aucun proxy")] {
        let t = tel(p);
        let ip = t.resoudre("localhost.exemple.fr").unwrap();
        assert!(t.echanger(ip.into(), port, b"x", 1).await.is_empty());
        assert!(t.echanger("1.1.1.1".parse().unwrap(), 443, b"x", 1).await.is_empty());
        let e = t.moteur.etat();
        assert!(e["souci"].as_str().unwrap().contains(dit), "{e}");
        // une connexion refusée aussitôt peut être retentée une fois par l'app : comptée deux fois
        assert!(e["refusees"].as_u64().unwrap() >= 2, "{e}");
        assert!(!e.to_string().contains("faux"), "mot de passe absent de l'état");
    }
    assert_eq!(vus.lock().unwrap().len(), 0);
    assert_eq!(touche.load(Ordering::Relaxed), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn adresses_locales_et_inconnues_refusees() {
    let (proxy, vus) = faux_proxy().await;
    let t = tel(proxy);
    for ip in ["192.168.1.1", "10.0.0.5", "100.100.100.100", "169.254.1.1", "198.18.200.200", "fe80::1", "fd00::5", "::ffff:192.168.1.1"] {
        assert!(t.echanger(ip.parse().unwrap(), 80, b"x", 1).await.is_empty(), "{ip}");
    }
    assert!(vus.lock().unwrap().iter().all(|c| c.contains("cloudflare")));
}

#[tokio::test(flavor = "multi_thread")]
async fn sans_reseau_ni_boucle_ni_faux_coupable() {
    let t = tel(json!({"hote": "203.0.113.9", "port": 8080}));
    let i = &t.moteur.interieur;
    assert_eq!(i.cible("203.0.113.9:8080".parse().unwrap()), None, "le tunnel vers lui-même");
    assert_eq!(i.cible("203.0.113.9:443".parse().unwrap()).as_deref(), Some("203.0.113.9:443"));
    let t = tel(json!({"hote": "127.0.0.1", "port": port_libre()}));
    t.moteur.reseau_change(false);
    assert!(t.echanger("1.1.1.1".parse().unwrap(), 443, b"x", 1).await.is_empty());
    assert_eq!(t.moteur.etat()["souci"], json!("l'iPhone n'a pas de réseau"));
}

#[tokio::test(flavor = "multi_thread")]
async fn destination_en_panne_sans_accuser_le_proxy() {
    let (proxy, _) = faux_proxy().await;
    let t = tel(proxy);
    let ip = t.resoudre("absent.fr").unwrap();
    assert!(t.echanger(ip.into(), 443, b"x", 1).await.is_empty());
    assert_eq!(t.moteur.etat()["souci"], Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn dns_en_tcp_aussi() {
    let (proxy, vus) = faux_proxy().await;
    let t = tel(proxy);
    let q = crate::noms::question("exemple.fr", 1);
    let mut envoi = (q.len() as u16).to_be_bytes().to_vec();
    envoi.extend(&q);
    let r = t.echanger("8.8.8.8".parse().unwrap(), 53, &envoi, q.len() + 18).await;
    assert_eq!(r.len(), q.len() + 18);
    assert!(vus.lock().unwrap().iter().all(|c| !c.contains(":53")));
}

#[tokio::test(flavor = "multi_thread")]
async fn commandes_de_la_ferme() {
    let (proxy, vus) = faux_proxy().await;
    let t = tel(Value::Null);
    assert_eq!(t.commander(json!({"commande": "etat"})).await, json!({"erreur": "jeton refusé"}));
    assert_eq!(t.commander(json!({"commande": "etat", "jeton": "autre"})).await, json!({"erreur": "jeton refusé"}));
    assert_eq!(t.commander(json!({"commande": "etat", "jeton": "secret"})).await["proxy"], Value::Null);
    let r = t.commander(json!({"commande": "proxy", "jeton": "secret", "proxy": {"hote": "a b", "port": 1}})).await;
    assert_eq!(r, json!({"erreur": "proxy illisible"}));
    let r = t.commander(json!({"commande": "proxy", "jeton": "secret", "proxy": proxy})).await;
    assert_eq!(r["proxy"]["hote"], "127.0.0.1");
    assert!(r["proxy"].get("mdp").is_none());
    assert!(t.garde.lock().unwrap()[0].contains("\"jeton\":\"secret\""));
    let ip = t.resoudre("exemple.fr").unwrap();
    assert_eq!(t.echanger(ip.into(), 443, b"b", 7).await, b"salut b", "nouveau proxy pris sans redémarrer");
    // plus de proxy : tout s'arrête aussitôt
    t.commander(json!({"commande": "proxy", "jeton": "secret", "proxy": null})).await;
    let avant = vus.lock().unwrap().len();
    assert!(t.echanger(ip.into(), 443, b"b", 7).await.is_empty());
    assert_eq!(vus.lock().unwrap().len(), avant);
}

#[tokio::test(flavor = "multi_thread")]
async fn changer_de_proxy_ferme_les_connexions() {
    let (proxy, _) = faux_proxy().await;
    let t = Arc::new(tel(proxy));
    let ip = t.resoudre("exemple.fr").unwrap();
    let u = t.clone();
    let longue = tokio::spawn(async move {
        let t0 = Instant::now();
        u.echanger(ip.into(), 443, b"x", 1_000_000).await;
        t0.elapsed()
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    t.moteur.reseau_change(true);
    assert!(longue.await.unwrap() < Duration::from_secs(4), "fermée, l'app peut recommencer");
}

#[test]
fn lecture_de_la_trace() {
    assert_eq!(ip_de_la_trace("HTTP/1.1 200 OK\r\n\r\nfl=1\nip=203.0.113.7\nts=1\n").as_deref(), Some("203.0.113.7"));
    assert_eq!(ip_de_la_trace("ip=pas une ip"), None);
}
