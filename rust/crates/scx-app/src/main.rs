//! App de bureau de scx. Elle lit la ferme de chaque machine (ce Mac, et les serveurs par un tunnel SSH avec ta
//! clé), le compte Apple (scx-apple), et envoie les gestes (ouvrir, fermer, déverrouiller, verrouiller).
//! Les secrets restent où ils sont : le jeton de chaque ferme est lu sur la machine elle-même.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

mod acces_site;
mod conso;
mod aide;
#[cfg(windows)]
mod icone;
mod lectures;
mod poste;
mod raccourci;
mod serveur_windows;
mod site_mac;

/// Une machine de la flotte : « local » (ce Mac) ou un serveur joint par SSH.
#[derive(Serialize, Deserialize, Clone)]
struct Machine {
    nom: String,
    /// Hôte SSH (alias de ~/.ssh/config ou utilisateur@adresse) ; vide pour cette machine
    #[serde(default)]
    hote: String,
    #[serde(default = "port_defaut")]
    port_api: u16,
    /// Fichier du jeton de la ferme, sur la machine
    #[serde(default = "jeton_defaut")]
    fichier_jeton: String,
    /// Allumage à distance (Wake-on-LAN), réglé depuis l'app quand la machine est allumée
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reveil: Option<Reveil>,
    /// « windows », ou vide (Linux) : les commandes envoyées par SSH ne sont pas les mêmes
    #[serde(default, skip_serializing_if = "String::is_empty")]
    systeme: String,
}

impl Machine {
    fn windows(&self) -> bool {
        self.systeme == "windows"
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Reveil {
    /// Adresse MAC de sa carte réseau
    mac: String,
    /// Autre machine de la liste, sur le même réseau local : elle relaie le signal quand ce Mac n'y est pas
    #[serde(default)]
    relais: String,
    /// Son adresse Tailscale
    #[serde(default)]
    tailscale: String,
    /// Adresse de diffusion de son réseau local (ex. 192.168.1.255)
    #[serde(default)]
    diffusion: String,
}

fn port_defaut() -> u16 {
    8700
}
fn jeton_defaut() -> String {
    "~/ios-ferme/jeton-chef".into()
}

fn maison() -> PathBuf {
    PathBuf::from(std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default())
}

fn fichier_machines() -> PathBuf {
    maison().join(".config/scx/machines.json")
}

fn lire_machines() -> Vec<Machine> {
    std::fs::read(fichier_machines()).ok().and_then(|o| serde_json::from_slice(&o).ok()).unwrap_or_default()
}

fn ecrire_machines(m: &[Machine]) -> Result<(), String> {
    let f = fichier_machines();
    std::fs::create_dir_all(f.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(&f, serde_json::to_vec_pretty(m).unwrap()).map_err(|e| e.to_string())
}

/// Le lien vers la ferme d'une machine : port local (tunnel SSH ou direct) et jeton.
struct Liaison {
    port: u16,
    jeton: String,
    _tunnel: Option<Child>,
}

#[derive(Default)]
struct Etat {
    liaisons: Mutex<HashMap<String, Arc<Liaison>>>,
    /// Tunnels vers la page en direct des sessions : « machine:port » → (port local, ssh)
    directs: Mutex<HashMap<String, (u16, Child)>>,
    http: reqwest::Client,
    lectures: lectures::Lectures,
    /// Connexion par identifiant Apple en cours : où envoyer la réponse de la personne au code à deux facteurs
    apple_2fa: Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<scx_apple::identifiant::Reponse2fa>>>>,
}

fn port_libre() -> Result<u16, String> {
    std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| e.to_string())
}

fn ssh(hote: &str) -> Command {
    let mut c = poste::cmd("ssh");
    c.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=6", "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3"]);
    c.arg(hote);
    c.stdin(Stdio::null()).kill_on_drop(true);
    c
}

async fn lire_jeton(m: &Machine) -> Result<String, String> {
    if m.hote.is_empty() {
        let chemin = m.fichier_jeton.strip_prefix("~/").map(|r| maison().join(r)).unwrap_or(PathBuf::from(&m.fichier_jeton));
        return std::fs::read_to_string(chemin).map(|j| j.trim().to_owned()).map_err(|_| "pas de ferme sur cette machine".into());
    }
    let sortie = tokio::time::timeout(Duration::from_secs(12), ssh(&m.hote).arg(if m.windows() { serveur_windows::commande(&serveur_windows::lire_fichier(&m.fichier_jeton)) } else { format!("cat {}", m.fichier_jeton) }).output())
        .await
        .map_err(|_| format!("{} ne répond pas en SSH", m.hote))?
        .map_err(|e| format!("ssh introuvable : {e}"))?;
    if !sortie.status.success() {
        let err = String::from_utf8_lossy(&sortie.stderr);
        return Err(if err.contains("Permission denied") {
            format!("SSH refusé par {} : ta clé n'y est pas autorisée", m.hote)
        } else if err.contains("No such file") {
            format!("pas de ferme scx sur {} ({} absent)", m.hote, m.fichier_jeton)
        } else {
            format!("SSH vers {} : {}", m.hote, err.trim().lines().last().unwrap_or("échec"))
        });
    }
    Ok(String::from_utf8_lossy(&sortie.stdout).trim().to_owned())
}

impl Etat {
    async fn liaison(&self, m: &Machine) -> Result<Arc<Liaison>, String> {
        if let Some(l) = self.liaisons.lock().await.get(&m.nom) {
            return Ok(l.clone());
        }
        let liaison = if m.hote.is_empty() {
            Liaison { port: m.port_api, jeton: lire_jeton(m).await?, _tunnel: None }
        } else {
            let port = port_libre()?;
            let mut tunnel = ssh(&m.hote)
                .args(["-N", "-o", "ExitOnForwardFailure=yes", "-L", &format!("{port}:127.0.0.1:{}", m.port_api)])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("tunnel SSH impossible : {e}"))?;
            // Le tunnel s'ouvre pendant que le jeton est lu ; il est prêt quand le port local répond.
            let ouverture = async {
                for _ in 0..240 {
                    if tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                        return true;
                    }
                    if !matches!(tunnel.try_wait(), Ok(None)) {
                        return false; // ssh a abandonné
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                false
            };
            let (jeton, pret) = tokio::join!(lire_jeton(m), ouverture);
            let jeton = jeton?; // sa raison d'abord : « clé refusée », « pas de ferme »…
            if !pret {
                return Err(format!("tunnel SSH vers {} pas ouvert", m.hote));
            }
            Liaison { port, jeton, _tunnel: Some(tunnel) }
        };
        let l = Arc::new(liaison);
        self.liaisons.lock().await.insert(m.nom.clone(), l.clone());
        Ok(l)
    }

    async fn appel(&self, m: &Machine, methode: reqwest::Method, route: &str, corps: Option<Value>) -> Result<Value, String> {
        let l = self.liaison(m).await?;
        let url = format!("http://127.0.0.1:{}/api/{route}", l.port);
        let mut r = self.http.request(methode, url).query(&[("jeton", &l.jeton)]).timeout(Duration::from_secs(if route == "preparer" { 320 } else if corps.is_some() { 100 } else { 8 }));
        if let Some(c) = corps {
            r = r.body(c.to_string());
        }
        match r.send().await {
            Ok(rep) if rep.status().is_success() => rep.json().await.map_err(erreur_propre),
            Ok(rep) => {
                // Le message de la ferme quand il y en a un (« nom déjà pris »…), sinon le code HTTP.
                let code = rep.status().as_u16();
                let corps: Value = rep.json().await.unwrap_or_default();
                if corps["pas_a_jour"] == true || (code == 404 && corps["erreur"] == "inconnu") {
                    return Err(format!("{} n'est pas à jour pour ça : mets-le à jour (flèche bleue à côté de son nom)", m.nom));
                }
                Err(corps["erreur"].as_str().map(str::to_owned).unwrap_or_else(|| format!("ferme : HTTP {code}")))
            }
            Err(e) => {
                // Tunnel tombé (veille, réseau) : refait au prochain appel.
                self.liaisons.lock().await.remove(&m.nom);
                Err(erreur_propre(e))
            }
        }
    }
}

impl Etat {
    async fn octets(&self, m: &Machine, route: &str, tel: &str) -> Result<(String, Vec<u8>), String> {
        self.octets_en(m, route, tel, if route == "capture" { 35 } else { 10 }).await
    }

    async fn octets_en(&self, m: &Machine, route: &str, tel: &str, secondes: u64) -> Result<(String, Vec<u8>), String> {
        let l = self.liaison(m).await?;
        let rep = self
            .http
            .get(format!("http://127.0.0.1:{}/api/{route}", l.port))
            .query(&[("jeton", l.jeton.as_str()), ("tel", tel)])
            .timeout(Duration::from_secs(secondes))
            .send()
            .await
            .map_err(erreur_propre)?;
        if !rep.status().is_success() {
            return Err(format!("HTTP {}", rep.status().as_u16()));
        }
        let type_ = rep.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("image/png").to_owned();
        Ok((type_, rep.bytes().await.map_err(erreur_propre)?.to_vec()))
    }
}

/// Une erreur réseau en français, sans l'adresse (elle porte le jeton de la ferme).
fn erreur_propre(e: reqwest::Error) -> String {
    if e.is_connect() || e.is_request() {
        "La ferme ne répond pas : elle redémarre sans doute (mise à jour). Nouvel essai tout seul.".into()
    } else if e.is_timeout() {
        "La ferme met trop de temps à répondre.".into()
    } else if e.is_decode() || e.is_body() {
        "Réponse de la ferme incomplète (elle redémarrait peut-être).".into()
    } else {
        e.without_url().to_string()
    }
}

fn machine(nom: &str) -> Result<Machine, String> {
    toutes_machines().into_iter().find(|m| m.nom == nom).ok_or_else(|| "machine inconnue".into())
}

fn toutes_machines() -> Vec<Machine> {
    let mut m = vec![Machine { nom: "Ce Mac".into(), hote: String::new(), port_api: 8700, fichier_jeton: jeton_defaut(), reveil: None, systeme: String::new() }];
    m.extend(lire_machines());
    m
}

/// État de toutes les fermes, lues en parallèle.
#[tauri::command]
async fn flotte(app: tauri::AppHandle) -> Result<Value, String> {
    Ok(flotte_valeur(&app).await)
}

/// État de toutes les fermes (l'app, et le site du Mac), sans attendre celles qui tardent : `attente` (rien reçu
/// d'elle encore) ou `retard` (son état d'avant).
async fn flotte_valeur(app: &tauri::AppHandle) -> Value {
    use tauri::Manager;
    let lectures = app.state::<Etat>().lectures.clone();
    let lues = toutes_machines().into_iter().map(|m| {
        let (lectures, app) = (lectures.clone(), app.clone());
        async move {
            let (nom, hote) = (m.nom.clone(), m.hote.clone());
            let cle = format!("{nom}\n{hote}\n{}", m.port_api);
            match lectures.lire(cle, async move { lire_ferme(&app.state::<Etat>(), &m).await }).await {
                lectures::Lu::Frais(v) => v,
                lectures::Lu::Ancien(mut v) => {
                    v["retard"] = true.into();
                    v
                }
                lectures::Lu::Attente => json!({"machine": nom, "hote": hote, "ok": false, "attente": true, "erreur": "connexion en cours…"}),
            }
        }
    });
    Value::Array(futures::future::join_all(lues).await)
}

async fn lire_ferme(etat: &Etat, m: &Machine) -> Value {
    match etat.appel(m, reqwest::Method::GET, "ferme", None).await {
        Ok(f) => {
            let par_tailscale = m.hote.rsplit('@').next().is_some_and(|h| h.starts_with("100.")) || adresse_ssh(&m.hote).await.starts_with("100.");
            json!({"machine": m.nom, "hote": m.hote, "ok": true, "ferme": f, "reveil": m.reveil.is_some(), "par_tailscale": !m.hote.is_empty() && par_tailscale})
        }
        // ferme injoignable : la machine est-elle éteinte (Tailscale hors ligne, SSH fermé) ?
        Err(e) => {
            let (eteinte, adresse) = if m.hote.is_empty() { (false, String::new()) } else { machine_eteinte(m).await };
            let allumable = eteinte && (m.reveil.is_some() || mac_arp(&adresse).await.is_some());
            json!({"machine": m.nom, "hote": m.hote, "ok": false, "erreur": e, "eteinte": eteinte, "allumable": allumable, "reveil": m.reveil.is_some()})
        }
    }
}

/// Adresse réelle d'un hôte SSH (alias de ~/.ssh/config résolu), gardée 5 min
async fn adresse_ssh(hote: &str) -> String {
    static CACHE: std::sync::LazyLock<std::sync::Mutex<HashMap<String, (std::time::Instant, String)>>> = std::sync::LazyLock::new(Default::default);
    if let Some((t, a)) = CACHE.lock().unwrap().get(hote) {
        if t.elapsed() < Duration::from_secs(300) {
            return a.clone();
        }
    }
    let sortie = tokio::time::timeout(Duration::from_secs(3), poste::cmd("ssh").args(["-G", hote]).stdin(Stdio::null()).output()).await;
    let Ok(Ok(o)) = sortie else { return String::new() };
    let a = String::from_utf8_lossy(&o.stdout).lines().find_map(|l| l.strip_prefix("hostname ").map(str::to_owned)).unwrap_or_default();
    CACHE.lock().unwrap().insert(hote.to_owned(), (std::time::Instant::now(), a.clone()));
    a
}

fn tailscale_bin() -> &'static str {
    [r"C:\Program Files\Tailscale\tailscale.exe", "/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/opt/homebrew/bin/tailscale", "/usr/local/bin/tailscale"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
        .unwrap_or("tailscale")
}

/// Ce que Tailscale sait d'une machine (par son nom ou ses adresses) : en ligne ou non ; None si inconnue
async fn tailscale_en_ligne(noms: &[&str], adresses: &[&str]) -> Option<bool> {
    let o = tokio::time::timeout(Duration::from_secs(3), poste::cmd(tailscale_bin()).args(["status", "--json"]).stdin(Stdio::null()).output()).await.ok()?.ok()?;
    let v: Value = serde_json::from_slice(&o.stdout).ok()?;
    let noms: Vec<String> = noms.iter().filter(|n| !n.is_empty()).map(|n| n.to_lowercase()).collect();
    v["Peer"].as_object()?.values().find_map(|p| {
        let hote = p["HostName"].as_str().unwrap_or("").to_lowercase();
        let dns = p["DNSName"].as_str().unwrap_or("").split('.').next().unwrap_or("").to_lowercase();
        let ips: Vec<&str> = p["TailscaleIPs"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
        let lui = noms.iter().any(|n| *n == hote || *n == dns) || adresses.iter().any(|a| !a.is_empty() && ips.contains(a));
        if lui { p["Online"].as_bool() } else { None }
    })
}

async fn port_ssh_ouvert(adresse: &str) -> bool {
    !adresse.is_empty() && matches!(tokio::time::timeout(Duration::from_millis(1500), tokio::net::TcpStream::connect((adresse, 22))).await, Ok(Ok(_)))
}

/// Éteinte : ni Tailscale ni SSH ne la voient. Renvoie aussi son adresse.
async fn machine_eteinte(m: &Machine) -> (bool, String) {
    let adresse = adresse_ssh(&m.hote).await;
    let nom_ssh = m.hote.rsplit('@').next().unwrap_or(&m.hote);
    let ts = m.reveil.as_ref().map(|r| r.tailscale.as_str()).unwrap_or("");
    if tailscale_en_ligne(&[&m.nom, nom_ssh], &[&adresse, ts]).await == Some(true) {
        return (false, adresse);
    }
    (!adresse.is_empty() && !port_ssh_ouvert(&adresse).await, adresse)
}

/// Adresse MAC d'une machine du réseau local, d'après le cache ARP de ce Mac
async fn mac_arp(adresse: &str) -> Option<String> {
    if adresse.parse::<std::net::Ipv4Addr>().is_err() {
        return None;
    }
    let o = tokio::time::timeout(Duration::from_secs(2), poste::cmd(if cfg!(windows) { "arp" } else { "/usr/sbin/arp" }).args([if cfg!(windows) { "-a" } else { "-n" }, adresse]).stdin(Stdio::null()).output()).await.ok()?.ok()?;
    let t = String::from_utf8_lossy(&o.stdout).to_string();
    let mac = poste::mac_dans_arp(&t, adresse)?;
    mac_octets(&mac).ok().map(|_| mac)
}

fn mac_octets(mac: &str) -> Result<Vec<u8>, String> {
    let o: Vec<u8> = mac.split([':', '-']).filter_map(|x| u8::from_str_radix(x, 16).ok()).collect();
    if o.len() == 6 && mac.split([':', '-']).count() == 6 { Ok(o) } else { Err(format!("adresse MAC invalide : {mac}")) }
}

/// Adresse de diffusion /24 d'une adresse IPv4 privée (192.168.1.229 → 192.168.1.255)
fn diffusion(adresse: &str) -> Option<String> {
    let ip: std::net::Ipv4Addr = adresse.parse().ok()?;
    let o = ip.octets();
    ip.is_private().then(|| format!("{}.{}.{}.255", o[0], o[1], o[2]))
}

/// Allume une machine éteinte : paquet Wake-on-LAN depuis ce Mac, et par son relais (via Tailscale) s'il y en a un.
#[tauri::command]
async fn allumer_machine(machine: String) -> Result<String, String> {
    let m = self::machine(&machine)?;
    let adresse = adresse_ssh(&m.hote).await;
    let r = m.reveil.clone().unwrap_or_default();
    let mac = if !r.mac.is_empty() { r.mac.clone() } else {
        mac_arp(&adresse).await.ok_or("adresse MAC inconnue : configure l'allumage à distance la prochaine fois qu'elle est allumée")?
    };
    let octets = mac_octets(&mac)?;
    let paquet: Vec<u8> = [vec![0xffu8; 6], octets.repeat(16)].concat();
    let mut cibles = vec!["255.255.255.255".to_owned()];
    cibles.extend(diffusion(&adresse));
    if !r.diffusion.is_empty() && !cibles.contains(&r.diffusion) {
        cibles.push(r.diffusion.clone());
    }
    let mut par = Vec::new();
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        let _ = sock.set_broadcast(true);
        let mut un = false;
        for c in &cibles {
            for port in [9u16, 7] {
                un |= sock.send_to(&paquet, (c.as_str(), port)).is_ok();
            }
        }
        if un {
            par.push("ce Mac".to_owned());
        }
    }
    if let Ok(relais) = self::machine(&r.relais) {
        let hex = mac.replace([':', '-'], "");
        let script = format!(
            "python3 -c \"import socket;s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM);s.setsockopt(socket.SOL_SOCKET,socket.SO_BROADCAST,1);p=bytes.fromhex('ff'*6+'{hex}'*16);[s.sendto(p,(a,9)) for a in {cibles:?}]\""
        );
        let fait = tokio::time::timeout(Duration::from_secs(12), ssh(&relais.hote).arg(script).output()).await;
        if matches!(fait, Ok(Ok(ref o)) if o.status.success()) {
            par.push(relais.nom.clone());
        }
    }
    if par.is_empty() {
        return Err("le signal de réveil n'a pas pu partir".into());
    }
    Ok(format!("Signal de réveil envoyé à {} (par {}) : elle démarre en 30 s à 1 min", m.nom, par.join(" et ")))
}

/// Règle l'allumage à distance d'une machine allumée : Wake-on-LAN gardé au démarrage, MAC, relais sur
/// son réseau local, adresse Tailscale. Installe ethtool s'il manque (apt).
#[tauri::command]
async fn configurer_reveil(machine: String) -> Result<Value, String> {
    let mut m = self::machine(&machine)?;
    if m.hote.is_empty() {
        return Err("pas pour ce Mac".into());
    }
    const SCRIPT: &str = r#"IF=$(ip route show default | awk '{print $5; exit}')
echo "if=$IF"; echo "mac=$(cat /sys/class/net/$IF/address)"; echo "ip=$(ip -4 -o addr show $IF | awk '{print $4; exit}')"
echo "ts=$(tailscale ip -4 2>/dev/null | head -1)"
command -v ethtool >/dev/null || { command -v apt-get >/dev/null && sudo -n env DEBIAN_FRONTEND=noninteractive timeout 120 apt-get install -y -q ethtool >/dev/null 2>&1; }
printf '[Unit]
Description=Allumage a distance (Wake-on-LAN, scx)
After=network.target
[Service]
Type=oneshot
ExecStart=/bin/sh -c "echo enabled > /sys/class/net/%s/device/power/wakeup 2>/dev/null; command -v ethtool >/dev/null && ethtool -s %s wol g; true"
[Install]
WantedBy=multi-user.target
' "$IF" "$IF" | sudo -n tee /etc/systemd/system/scx-reveil.service >/dev/null && sudo -n systemctl daemon-reload && sudo -n systemctl enable --now scx-reveil.service >/dev/null 2>&1 && echo "service=ok"
command -v ethtool >/dev/null && echo "wol=$(sudo -n ethtool $IF 2>/dev/null | awk -F': ' '/^[[:space:]]*Wake-on/{print $2}')""#;
    let sortie = tokio::time::timeout(Duration::from_secs(150), ssh(&m.hote).arg(if m.windows() { serveur_windows::commande(serveur_windows::REVEIL) } else { SCRIPT.to_owned() }).output())
        .await
        .map_err(|_| format!("{} ne répond pas en SSH", m.nom))?
        .map_err(|e| e.to_string())?;
    let texte = String::from_utf8_lossy(&sortie.stdout).to_string();
    let champ = |k: &str| texte.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).unwrap_or("").trim().to_owned();
    let (interface, mac, ip, ts) = (champ("if"), champ("mac"), champ("ip"), champ("ts"));
    mac_octets(&mac).map_err(|_| format!("{} : carte réseau introuvable", m.nom))?;
    // relais : une autre machine de la liste sur le même réseau local (de préférence jointe par Tailscale)
    let reseau = |cidr: &str| -> Option<(u32, u32)> {
        let (a, n) = cidr.split_once('/')?;
        let (a, n): (std::net::Ipv4Addr, u32) = (a.parse().ok()?, n.parse().ok()?);
        let masque = if n == 0 { 0 } else { u32::MAX << (32 - n.min(32)) };
        Some((u32::from(a) & masque, masque))
    };
    let mut relais = String::new();
    let diffusion_lan = reseau(&ip).map(|(net, masque)| std::net::Ipv4Addr::from(net | !masque).to_string()).unwrap_or_default();
    if let Some((net, masque)) = reseau(&ip) {
        let autres: Vec<Machine> = lire_machines().into_iter().filter(|x| x.nom != m.nom && !x.hote.is_empty()).collect();
        let essais = autres.iter().map(|x| async move {
            let o = tokio::time::timeout(Duration::from_secs(8), ssh(&x.hote).arg("command -v python3 >/dev/null && ip -4 -o addr show | awk '{print $4}'").output()).await;
            let Ok(Ok(o)) = o else { return None };
            let meme = String::from_utf8_lossy(&o.stdout).lines().filter_map(|l| l.trim().split_once('/')).any(|(a, _)| a.parse::<std::net::Ipv4Addr>().is_ok_and(|a| u32::from(a) & masque == net));
            if !meme {
                return None;
            }
            let par_tailscale = adresse_ssh(&x.hote).await.starts_with("100.");
            Some((par_tailscale, x.nom.clone()))
        });
        let mut ok: Vec<(bool, String)> = futures::future::join_all(essais).await.into_iter().flatten().collect();
        ok.sort_by_key(|(t, _)| !*t);
        relais = ok.into_iter().next().map(|(_, n)| n).unwrap_or_default();
    }
    m.reveil = Some(Reveil { mac: mac.clone(), relais: relais.clone(), tailscale: ts.clone(), diffusion: diffusion_lan });
    let mut machines = lire_machines();
    if let Some(x) = machines.iter_mut().find(|x| x.nom == m.nom) {
        x.reveil = m.reveil.clone();
    }
    ecrire_machines(&machines)?;
    let adresse = adresse_ssh(&m.hote).await;
    Ok(json!({
        "interface": interface, "mac": mac, "ip": ip, "relais": relais, "tailscale": ts,
        "service": champ("service") == "ok", "wol": champ("wol"),
        "adresse": adresse, "par_tailscale": adresse.starts_with("100."),
    }))
}

/// Installe Tailscale sur un serveur (script officiel) et le démarre. S'il faut l'ajouter au compte Tailscale,
/// renvoie le lien de connexion à ouvrir ; `tailscale_etat` suit ensuite la connexion.
#[tauri::command]
async fn installer_tailscale(machine: String) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    if m.windows() {
        return match tailscale_etat(machine).await {
            Ok(v) if v["connecte"] == true => Ok(v),
            _ => Err(format!("{} : installe Tailscale sur le PC depuis tailscale.com/download et connecte-le, puis recommence", m.nom)),
        };
    }
    const SCRIPT: &str = r#"command -v tailscale >/dev/null || curl -fsSL --max-time 120 https://tailscale.com/install.sh | sudo -n sh >/dev/null 2>&1
command -v tailscale >/dev/null || { echo "erreur=installation de Tailscale impossible"; exit 0; }
sudo -n systemctl enable --now tailscaled >/dev/null 2>&1
sudo -n tailscale status >/dev/null 2>&1 || sudo -n tailscale up --timeout=6s >/dev/null 2>&1
true"#;
    let sortie = tokio::time::timeout(Duration::from_secs(240), ssh(&m.hote).arg(SCRIPT).output())
        .await
        .map_err(|_| format!("{} : installation trop longue", m.nom))?
        .map_err(|e| e.to_string())?;
    let texte = String::from_utf8_lossy(&sortie.stdout);
    if let Some(e) = texte.lines().find_map(|l| l.strip_prefix("erreur=")) {
        return Err(format!("{} : {e}", m.nom));
    }
    tailscale_etat(machine).await
}

/// État de Tailscale sur un serveur : connecté (avec son adresse) ou en attente de connexion (avec le lien).
#[tauri::command]
async fn tailscale_etat(machine: String) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    let sortie = tokio::time::timeout(Duration::from_secs(20), ssh(&m.hote).arg(if m.windows() { serveur_windows::commande(serveur_windows::TAILSCALE_ETAT) } else { "sudo -n tailscale status --json 2>/dev/null || tailscale status --json".into() }).output())
        .await
        .map_err(|_| format!("{} ne répond pas en SSH", m.nom))?
        .map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_slice(&sortie.stdout).map_err(|_| format!("{} : Tailscale n'est pas installé", m.nom))?;
    let ip = v["Self"]["TailscaleIPs"].as_array().and_then(|a| a.iter().filter_map(|x| x.as_str()).find(|x| x.contains('.'))).unwrap_or("").to_owned();
    Ok(json!({
        "etat": v["BackendState"], "connecte": v["BackendState"] == "Running", "url": v["AuthURL"], "ip": ip,
        "mac_tailscale": std::path::Path::new(tailscale_bin()).exists(),
    }))
}

// ---------------------------------------------------------------- installation d'un serveur, suivie en direct

/// Le script d'installation des serveurs, livré avec l'app (même version qu'elle)
const INSTALLEUR_LINUX: &str = include_str!("../../../../installer/linux.sh");

#[derive(Clone, Default, Serialize)]
struct EtapeInstall {
    titre: String,
    /// attente, encours, fait, erreur
    etat: String,
    detail: String,
}

#[derive(Clone, Default, Serialize)]
struct SuiviInstall {
    nom: String,
    etapes: Vec<EtapeInstall>,
    /// lien pour ajouter le serveur au compte Tailscale, tant qu'il n'est pas validé
    tailscale_url: String,
    fini: bool,
    erreur: String,
}

impl SuiviInstall {
    fn envoyer(&self, app: &tauri::AppHandle) {
        use tauri::Emitter;
        let _ = app.emit("installation_serveur", self);
    }
    fn commencer(&mut self, app: &tauri::AppHandle, titre: &str) {
        if let Some(e) = self.etapes.iter_mut().find(|e| e.etat == "encours") {
            e.etat = "fait".into();
        }
        self.etapes.push(EtapeInstall { titre: titre.into(), etat: "encours".into(), detail: String::new() });
        self.envoyer(app);
    }
    fn detail(&mut self, app: &tauri::AppHandle, d: &str) {
        if let Some(e) = self.etapes.iter_mut().rev().find(|e| e.etat == "encours") {
            e.detail = d.to_owned();
        }
        self.envoyer(app);
    }
    fn finir_etape(&mut self, app: &tauri::AppHandle) {
        if let Some(e) = self.etapes.iter_mut().find(|e| e.etat == "encours") {
            e.etat = "fait".into();
        }
        self.envoyer(app);
    }
    fn echec(&mut self, app: &tauri::AppHandle, raison: String) -> String {
        if let Some(e) = self.etapes.iter_mut().find(|e| e.etat == "encours") {
            e.etat = "erreur".into();
        }
        self.erreur = raison.clone();
        self.envoyer(app);
        raison
    }
}

/// Lance une commande SSH en lui donnant un texte sur son entrée (mot de passe, script). Sortie et code.
async fn ssh_avec_entree(mut c: Command, entree: &str, secondes: u64) -> Result<(bool, String), String> {
    use tokio::io::AsyncWriteExt;
    let mut enfant = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    if let Some(mut e) = enfant.stdin.take() {
        let _ = e.write_all(entree.as_bytes()).await;
    }
    let o = tokio::time::timeout(Duration::from_secs(secondes), enfant.wait_with_output()).await.map_err(|_| "trop long".to_owned())?.map_err(|e| e.to_string())?;
    let texte = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    Ok((o.status.success(), texte))
}

/// Ce Mac a-t-il une clé SSH ? Sinon une clé ed25519 est créée (sans phrase de passe).
async fn cle_ssh() -> Result<PathBuf, String> {
    let cle = maison().join(".ssh/id_ed25519");
    if !cle.exists() {
        let _ = std::fs::create_dir_all(maison().join(".ssh"));
        let o = poste::cmd("ssh-keygen").args(["-q", "-t", "ed25519", "-N", ""]).arg("-f").arg(&cle).stdin(Stdio::null()).output().await.map_err(|e| e.to_string())?;
        if !o.status.success() {
            return Err("impossible de créer la clé SSH de ce Mac".into());
        }
    }
    Ok(cle)
}

/// Autorise la clé de ce poste sur le serveur avec son mot de passe (une fois) : la clé publique passe par l'entrée de
/// ssh. Le système est demandé d'abord : Linux et Windows ne rangent pas les clés au même endroit.
async fn autoriser_cle(hote: &str, mdp: &str) -> Result<(), String> {
    let cle = std::fs::read_to_string(cle_ssh().await?.with_extension("pub")).map_err(|e| e.to_string())?;
    let systeme = serveur_windows::systeme_lu(&avec_mdp(hote, mdp, serveur_windows::SONDE, "").await?).ok_or("le serveur ne dit pas s'il est sous Linux ou Windows")?;
    let commande = if systeme == "windows" {
        serveur_windows::commande(serveur_windows::AUTORISER)
    } else {
        r#"umask 077; mkdir -p ~/.ssh; K=$(cat); F=~/.ssh/authorized_keys; touch $F; grep -qxF "$K" $F || { [ -z "$(tail -c1 $F)" ] || echo >> $F; echo "$K" >> $F; }"#.to_owned()
    };
    avec_mdp(hote, mdp, &commande, &format!("{}\n", cle.trim())).await.map(|_| ())
}

/// Lance une commande sur un serveur avec son mot de passe, donné par SSH_ASKPASS (jamais écrit sur le disque, ni dans
/// une commande). Rend sa sortie.
async fn avec_mdp(hote: &str, mdp: &str, commande: &str, entree: &str) -> Result<String, String> {
    let mut c = poste::cmd("ssh");
    c.args(["-o", "StrictHostKeyChecking=accept-new", "-o", "ConnectTimeout=8", "-o", "PreferredAuthentications=password,keyboard-interactive", "-o", "NumberOfPasswordPrompts=1", hote, commande]);
    // ssh demande le mot de passe au programme de SSH_ASKPASS : un petit script, ou cette app sous Windows (poste::preparer)
    #[cfg(unix)]
    let aide = {
        use std::os::unix::fs::PermissionsExt;
        let aide = std::env::temp_dir().join(format!("scx-askpass-{}", std::process::id()));
        std::fs::write(&aide, "#!/bin/sh\nprintf '%s\\n' \"$SCX_MDP\"\n").map_err(|e| e.to_string())?;
        let _ = std::fs::set_permissions(&aide, std::fs::Permissions::from_mode(0o700));
        aide
    };
    #[cfg(not(unix))]
    let aide = std::env::current_exe().map_err(|e| e.to_string())?;
    c.env("SSH_ASKPASS", &aide).env("SSH_ASKPASS_REQUIRE", "force").env("DISPLAY", ":0").env("SCX_ASKPASS", "1").env("SCX_MDP", mdp);
    let fait = ssh_avec_entree(c, entree, 40).await;
    #[cfg(unix)]
    let _ = std::fs::remove_file(&aide);
    match fait? {
        (true, t) => Ok(t),
        (false, t) if t.contains("Permission denied") => Err("mot de passe ou utilisateur refusé".into()),
        (false, t) => Err(t.trim().lines().last().unwrap_or("échec").to_owned()),
    }
}

/// Ajoute un serveur et y installe tout ce qu'il faut, en racontant chaque étape à l'app (événement
/// « installation_serveur ») : connexion, droits, paquets, usbmuxd, Rust, ferme, réveil, Tailscale.
#[tauri::command]
async fn installer_serveur(app: tauri::AppHandle, etat: tauri::State<'_, Etat>, nom: String, hote: String, mdp: String) -> Result<Value, String> {
    let (nom, hote) = (nom.trim().to_owned(), hote.trim().to_owned());
    if nom.is_empty() || hote.is_empty() || hote.starts_with('-') || hote.rsplit('@').next().is_some_and(|a| a.is_empty() || a.contains(char::is_whitespace)) {
        return Err("nom et adresse requis".into()); // un nom d'utilisateur Windows peut contenir des espaces
    }
    if nom == "Ce Mac" || lire_machines().iter().any(|m| m.nom == nom) {
        return Err(format!("« {nom} » existe déjà"));
    }
    let mut s = SuiviInstall { nom: nom.clone(), ..Default::default() };

    // 1. connexion : la clé de ce Mac, sinon le mot de passe une fois
    s.commencer(&app, "Connexion au serveur");
    let essai = |h: String| async move {
        tokio::time::timeout(Duration::from_secs(15), poste::cmd("ssh").args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=8", "-o", "StrictHostKeyChecking=accept-new", &h, "exit"]).stdin(Stdio::null()).output())
            .await
            .map(|r| r.is_ok_and(|o| o.status.success()))
            .unwrap_or(false)
    };
    if !essai(hote.clone()).await {
        let adresse = adresse_ssh(&hote).await;
        let ouvert = port_ssh_ouvert(&adresse).await || tokio::time::timeout(Duration::from_secs(3), tokio::net::TcpStream::connect((adresse.as_str(), 22))).await.is_ok_and(|r| r.is_ok());
        if !ouvert {
            return Err(s.echec(&app, format!("Rien ne répond à l'adresse {adresse} : vérifie qu'il est allumé, branché à ta box, et que son serveur SSH est activé")));
        }
        if mdp.is_empty() {
            return Err(s.echec(&app, "Ce Mac n'est pas encore autorisé sur le serveur : donne son mot de passe".into()));
        }
        s.detail(&app, "autorisation de ce Mac (clé SSH)");
        if let Err(e) = autoriser_cle(&hote, &mdp).await {
            return Err(s.echec(&app, format!("Connexion impossible : {e}")));
        }
        if !essai(hote.clone()).await {
            return Err(s.echec(&app, "Connexion impossible après l'autorisation".into()));
        }
    }
    // Linux ou Windows : les commandes ne sont pas les mêmes
    let Some(systeme) = serveur_windows::systeme(&hote).await else {
        return Err(s.echec(&app, "Le serveur ne dit pas s'il est sous Linux ou Windows : réessaie".into()));
    };
    let windows = systeme == "windows";
    s.detail(&app, if windows { "Windows détecté" } else { "Linux détecté" });
    let m = Machine { nom: nom.clone(), hote: hote.clone(), port_api: 8700, fichier_jeton: jeton_defaut(), reveil: None, systeme: if windows { "windows".into() } else { String::new() } };

    // déjà une ferme : rien à installer
    let mut deja = etat.appel(&m, reqwest::Method::GET, "ferme", None).await.is_ok();
    if deja && windows {
        // la ferme de l'app ouverte sur ce PC ne compte pas : elle s'arrête avec l'app
        deja = serveur_windows::executer(&m, "if(Test-Path \"$env:USERPROFILE\\ios-ferme\\service\"){'oui'}", 20).await.is_ok_and(|t| t == "oui");
    }
    if deja {
        s.detail(&app, "ios-scrcpy y tourne déjà : rien à installer");
    }
    if !deja && windows {
        let fait = serveur_windows::installer(&hote, |l| match l.strip_prefix("== ") {
            Some(t) => s.commencer(&app, t),
            None => s.detail(&app, l),
        })
        .await;
        if let Err(e) = fait {
            return Err(s.echec(&app, e));
        }
        s.finir_etape(&app);
    } else if !deja {
        if tokio::time::timeout(Duration::from_secs(15), ssh(&hote).arg("uname -s").output()).await.is_ok_and(|r| r.is_ok_and(|o| o.stdout.starts_with(b"Darwin"))) {
            return Err(s.echec(&app, "C'est un Mac : ouvre l'app ios-scrcpy dessus pour lancer sa ferme, puis ajoute-le".into()));
        }
        // 2. droits : sudo sans mot de passe le temps de l'installation (retiré à la fin)
        s.commencer(&app, "Droits d'installation");
        let sans_mdp = matches!(tokio::time::timeout(Duration::from_secs(15), ssh(&hote).arg("sudo -n true").output()).await, Ok(Ok(ref o)) if o.status.success());
        if !sans_mdp {
            if mdp.is_empty() {
                return Err(s.echec(&app, "Il faut le mot de passe du serveur pour installer".into()));
            }
            let mut c = poste::cmd("ssh");
            c.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=8", &hote]);
            c.arg(r#"command -v sudo >/dev/null || { echo SANS_SUDO; exit 3; }; U=$(id -un); sudo -S -p '' sh -c "echo '$U ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/scx-installation && chmod 440 /etc/sudoers.d/scx-installation""#);
            let (ok, sortie) = ssh_avec_entree(c, &format!("{mdp}\n"), 30).await.map_err(|e| s.echec(&app, e))?;
            if !ok {
                let raison = if sortie.contains("SANS_SUDO") {
                    "sudo n'est pas installé : réinstalle Debian en laissant le mot de passe root vide".to_owned()
                } else if sortie.contains("not in the sudoers") || sortie.contains("n'apparaît pas dans") {
                    "cet utilisateur n'a pas le droit d'administrer le serveur (sudo)".to_owned()
                } else {
                    "mot de passe refusé par sudo".to_owned()
                };
                return Err(s.echec(&app, raison));
            }
        }

        // 3. le script d'installation, lu ligne à ligne : chaque « == étape » devient une étape de l'app
        // déposé dans un fichier d'abord : lu sur l'entrée, apt et curl en mangeraient la suite
        let mut c = poste::cmd("ssh");
        c.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=8", &hote, "cat > /tmp/scx-installation.sh"]);
        let (ok, sortie) = ssh_avec_entree(c, INSTALLEUR_LINUX, 30).await.map_err(|e| s.echec(&app, e))?;
        if !ok {
            return Err(s.echec(&app, format!("envoi du script impossible : {}", sortie.trim())));
        }
        let mut c = ssh(&hote);
        c.arg("bash /tmp/scx-installation.sh; r=$?; rm -f /tmp/scx-installation.sh; exit $r").stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut enfant = c.spawn().map_err(|e| s.echec(&app, e.to_string()))?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        for flux in [enfant.stdout.take().map(|x| Box::new(x) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), enfant.stderr.take().map(|x| Box::new(x) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)].into_iter().flatten() {
            let tx = tx.clone();
            tokio::spawn(async move {
                use tokio::io::AsyncBufReadExt;
                let mut l = tokio::io::BufReader::new(flux).lines();
                while let Ok(Some(ligne)) = l.next_line().await {
                    let _ = tx.send(ligne);
                }
            });
        }
        drop(tx);
        let ansi = |t: &str| {
            let mut r = String::new();
            let mut dans = false;
            for ch in t.chars() {
                if ch == '\u{1b}' { dans = true; continue; }
                if dans { if ch.is_ascii_alphabetic() { dans = false; } continue; }
                r.push(ch);
            }
            r.trim().to_owned()
        };
        let limite = tokio::time::Instant::now() + Duration::from_secs(3600);
        loop {
            let ligne = match tokio::time::timeout_at(limite, rx.recv()).await {
                Ok(Some(l)) => ansi(&l),
                Ok(None) => break,
                Err(_) => { let _ = enfant.kill().await; return Err(s.echec(&app, "installation trop longue (plus d'une heure)".into())); }
            };
            if ligne.is_empty() { continue; }
            if let Some(t) = ligne.strip_prefix("== ") {
                s.tailscale_url.clear();
                s.commencer(&app, t);
            } else if let Some(u) = ligne.split_whitespace().find(|w| w.starts_with("https://login.tailscale.com/")) {
                s.tailscale_url = u.to_owned();
                s.detail(&app, "à valider sur ton compte Tailscale");
            } else {
                if s.tailscale_url.is_empty() || ligne.contains("Tailscale connecté") {
                    if ligne.contains("Tailscale connecté") { s.tailscale_url.clear(); }
                    s.detail(&app, ligne.trim_start_matches('✓').trim());
                }
            }
        }
        let fin = enfant.wait().await.map_err(|e| s.echec(&app, e.to_string()))?;
        if !fin.success() {
            let derniere = s.etapes.iter().rev().find(|e| e.etat == "encours").map(|e| e.detail.clone()).unwrap_or_default();
            return Err(s.echec(&app, format!("l'installation s'est arrêtée{}", if derniere.is_empty() { String::new() } else { format!(" : {derniere}") })));
        }
        s.finir_etape(&app);
    }

    // 4. dans l'app : la ferme, puis l'allumage à distance et Tailscale si possible
    s.commencer(&app, "Ajout dans l'app");
    let mut ferme = Err(String::new());
    for _ in 0..20 {
        ferme = etat.appel(&m, reqwest::Method::GET, "ferme", None).await;
        if ferme.is_ok() { break; }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    if let Err(e) = ferme {
        return Err(s.echec(&app, format!("la ferme ne répond pas : {e}")));
    }
    let mut machines = lire_machines();
    machines.push(m.clone());
    ecrire_machines(&machines).map_err(|e| s.echec(&app, e))?;
    s.finir_etape(&app);
    s.commencer(&app, "Allumage à distance");
    match configurer_reveil(nom.clone()).await {
        Ok(r) => s.detail(&app, &format!("actif ({}){}", r["mac"].as_str().unwrap_or(""), r["relais"].as_str().filter(|x| !x.is_empty()).map(|x| format!(", relais {x}")).unwrap_or_default())),
        Err(e) => s.detail(&app, &format!("pas activé : {e}")),
    }
    s.finir_etape(&app);
    if matches!(tailscale_etat(nom.clone()).await, Ok(ref v) if v["connecte"] == true) {
        s.commencer(&app, "Accès de partout (Tailscale)");
        match passer_tailscale(etat.clone(), nom.clone()).await {
            Ok(t) => s.detail(&app, &t),
            Err(e) => s.detail(&app, &e),
        }
        s.finir_etape(&app);
    }
    // Linux : les droits d'installation sont retirés (l'installeur a posé les droits restreints de l'app)
    if !windows {
        let _ = tokio::time::timeout(Duration::from_secs(15), ssh(&self::machine(&nom).map(|x| x.hote).unwrap_or(hote.clone())).arg("sudo -n rm -f /etc/sudoers.d/scx-installation").output()).await;
    }
    s.fini = true;
    s.envoyer(&app);
    Ok(serde_json::to_value(&s).unwrap_or_default())
}

/// Joint la machine par son adresse Tailscale (de partout) au lieu de son adresse locale.
#[tauri::command]
async fn passer_tailscale(etat: tauri::State<'_, Etat>, machine: String) -> Result<String, String> {
    let m = self::machine(&machine)?;
    let mut ts = m.reveil.as_ref().map(|r| r.tailscale.clone()).unwrap_or_default();
    if ts.is_empty() {
        ts = tailscale_etat(machine.clone()).await?["ip"].as_str().unwrap_or("").to_owned();
    }
    if ts.is_empty() {
        return Err(format!("{} n'est pas encore connectée à Tailscale", m.nom));
    }
    let o = tokio::time::timeout(Duration::from_secs(3), poste::cmd("ssh").args(["-G", &m.hote]).stdin(Stdio::null()).output()).await.map_err(|_| "ssh -G")?.map_err(|e| e.to_string())?;
    let utilisateur = String::from_utf8_lossy(&o.stdout).lines().find_map(|l| l.strip_prefix("user ").map(str::to_owned)).unwrap_or_default();
    let hote = if utilisateur.is_empty() { ts.clone() } else { format!("{utilisateur}@{ts}") };
    // même machine, jointe par le réseau Tailscale : sa clé d'hôte est acceptée à la première connexion
    let essai = tokio::time::timeout(
        Duration::from_secs(15),
        poste::cmd("ssh").args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=8", "-o", "StrictHostKeyChecking=accept-new", &hote, "exit"]).stdin(Stdio::null()).output(),
    )
    .await
    .map_err(|_| format!("{hote} ne répond pas en SSH"))?
    .map_err(|e| e.to_string())?;
    if !essai.status.success() {
        return Err(format!("{hote} : {}", String::from_utf8_lossy(&essai.stderr).trim().lines().last().unwrap_or("échec SSH")));
    }
    let mut machines = lire_machines();
    if let Some(x) = machines.iter_mut().find(|x| x.nom == m.nom) {
        x.hote = hote.clone();
        if let Some(r) = x.reveil.as_mut() {
            r.tailscale = ts.clone();
        }
    }
    ecrire_machines(&machines)?;
    etat.liaisons.lock().await.remove(&m.nom);
    Ok(format!("{} est jointe par Tailscale ({hote}) : de partout", m.nom))
}

/// ouvrir, fermer, deverrouiller, verrouiller, relancer (WDA), tester, bouton (accueil, apps, volume)
#[tauri::command]
async fn geste(etat: tauri::State<'_, Etat>, machine: String, action: String, tel: String, nom: Option<String>) -> Result<Value, String> {
    if !["ouvrir", "fermer", "deverrouiller", "verrouiller", "relancer", "tester", "bouton", "relancer_session", "relancer_usb"].contains(&action.as_str()) {
        return Err("geste inconnu".into());
    }
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, &action, Some(json!({"tel": tel, "nom": nom}))).await
}

/// Organisation de l'écran d'accueil d'un iPhone (plist XML), pour la coller sur un autre.
#[tauri::command]
async fn icones_lire(etat: tauri::State<'_, Etat>, machine: String, tel: String) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "icones_lire", Some(json!({"tel": tel}))).await
}

/// Range l'écran d'accueil d'un iPhone comme l'organisation copiée.
#[tauri::command]
async fn icones_ecrire(etat: tauri::State<'_, Etat>, machine: String, tel: String, plist: String) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "icones_ecrire", Some(json!({"tel": tel, "plist": plist}))).await
}

/// Retire un iPhone de la ferme (session arrêtée, ligne ôtée de ferme.json). Rien n'est fait sur l'iPhone.
#[tauri::command]
async fn retirer_tel(etat: tauri::State<'_, Etat>, machine: String, tel: String) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "retirer", Some(json!({"tel": tel}))).await
}

/// Fait signer WDA pour un iPhone (inscription chez Apple puis re-signature) : quand la ferme ne le fait pas d'office.
#[tauri::command]
async fn signer_tel(etat: tauri::State<'_, Etat>, machine: String, tel: String) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "signer", Some(json!({"tel": tel}))).await
}

/// Version des fermes que cette app attend (empreinte du code) et le commit d'où un serveur la télécharge.
#[tauri::command]
fn version_app() -> Value {
    json!({"empreinte": env!("SCX_EMPREINTE"), "commit": env!("SCX_COMMIT")})
}

/// Met un serveur à jour : il télécharge le code de cette version de l'app (GitHub), compile scx, puis remplace
/// le binaire de son service scx-ferme (l'ancien gardé en .avant-maj). Chaque étape part en événement
/// « maj_serveur ». La compilation prend quelques minutes (la première, plus longue).
#[tauri::command]
async fn mettre_a_jour_serveur(app: tauri::AppHandle, etat: tauri::State<'_, Etat>, machine: String) -> Result<String, String> {
    use tauri::Emitter;
    let m = self::machine(&machine)?;
    if m.hote.is_empty() {
        return Err("ce Mac se met à jour avec l'app".into());
    }
    let dire = |texte: &str, pct: u32| { let _ = app.emit("maj_serveur", json!({"machine": machine, "texte": texte, "pct": pct})); };
    if m.windows() {
        dire("connexion", 2);
        let (mut pct, mut titre) = (2, String::new());
        let fait = serveur_windows::installer(&m.hote, |l| {
            if let Some(t) = l.strip_prefix("== ") {
                pct = (pct + 18).min(95);
                titre = t.to_lowercase();
            }
            dire(&titre, pct);
        })
        .await;
        etat.liaisons.lock().await.remove(&m.nom);
        fait?;
        dire("à jour", 100);
        return Ok(format!("{} est à jour", m.nom));
    }
    let commit = env!("SCX_COMMIT");
    let script = format!(r#"set -e
exec 2>&1
C="{commit}"; S="$HOME/.cache/scx-source"
B=$(systemctl show -p ExecStart --value scx-ferme | sed -n 's/.*path=\([^ ;]*\).*/\1/p')
[ -x "$B" ] || {{ echo "ERREUR service scx-ferme introuvable"; exit 3; }}
echo "ETAPE téléchargement du code"
rm -rf "$S.neuf"; mkdir -p "$S.neuf"
curl -fsSL "https://codeload.github.com/nunosint/ios-scrcpy/tar.gz/${{C:-main}}" 2>/dev/null | tar xz -C "$S.neuf" --strip-components=1   || {{ rm -rf "$S.neuf"; mkdir -p "$S.neuf"; curl -fsSL https://codeload.github.com/nunosint/ios-scrcpy/tar.gz/main | tar xz -C "$S.neuf" --strip-components=1; }}
[ -d "$S/rust/target" ] && mv "$S/rust/target" "$S.neuf/rust/target"
rm -rf "$S"; mv "$S.neuf" "$S"
echo "ETAPE compilation (quelques minutes)"
. "$HOME/.cargo/env" 2>/dev/null || true
command -v cargo >/dev/null || {{ echo "ERREUR Rust absent : relance l'installation du serveur"; exit 3; }}
cd "$S/rust"
# nombre de paquets à compiler : l'avancement se compte aussi aux lignes « Compiling » (la barre de cargo peut manquer)
echo "TOTAL $(cargo tree -p scx -e normal,build --prefix none 2>/dev/null | sed 's/ (\*)$//' | sort -u | wc -l)"
CARGO_TERM_COLOR=never CARGO_TERM_PROGRESS_WHEN=always CARGO_TERM_PROGRESS_WIDTH=60 nice cargo build --profile essai -p scx -j"$(nproc)"
[ -x target/essai/scx ] || {{ echo "ERREUR compilation ratée"; exit 3; }}
# WDA (l'app « ios-scrcpy » de l'iPhone) envoyé par l'app sans signature : signé ici avec le profil de cette machine,
# seulement s'il a changé (une nouvelle signature ferait réinstaller WDA sur tous les iPhones). Les sessions le
# remplacent sur les iPhones au prochain lancement de WDA (empreinte différente), sans redémarrage.
N="$HOME/.cache/scx-wda-non-signe.ipa"
if [ -s "$N" ] && [ -f "$HOME/.config/scx/signature/wda.mobileprovision" ] && ! cmp -s "$N" "$N.signe"; then
  IPA=$(systemctl show -p ExecStart --value scx-ferme | grep -o 'argv\[\][^;]*' | sed -n 's/.*--ipa-wda \([^ ]*\).*/\1/p')
  if [ -z "$IPA" ]; then
    IPA="$HOME/.local/share/scx/wda.ipa"; [ -f "$HOME/.config/ios-scrcpy/wda.ipa" ] && IPA="$HOME/.config/ios-scrcpy/wda.ipa"
  fi
  echo "ETAPE signature de WDA"
  if target/essai/scx apple signer-wda --ipa "$N" --sortie "$IPA.nouveau"; then
    mkdir -p "$(dirname "$IPA")"; [ -f "$IPA" ] && cp "$IPA" "$IPA.avant-maj"
    mv "$IPA.nouveau" "$IPA"; cp "$N" "$N.signe"
  else
    rm -f "$IPA.nouveau"; echo "WDA pas re-signé : l'ancien reste"
  fi
fi
echo "ETAPE redémarrage de la ferme"
# iPhones prêts déverrouillés avant l'arrêt : verrouillés sans session, ils refusent tout et la ferme relancée
# ne les reprenait pas (« déverrouille-le à la main »). Une ferme récente le fait elle-même en s'arrêtant (seulement
# ceux qui étaient verrouillés, notés dans reprise.json, refermés à la reprise) ; pour une ferme d'avant, le script
# les ouvre et les note.
J=$(cat "$HOME/ios-ferme/jeton-chef" 2>/dev/null || true)
ETAT=$(curl -s -m 10 "http://127.0.0.1:8700/api/ferme?jeton=$J" 2>/dev/null || true)
if ! printf '%s' "$ETAT" | grep -q '"reprise_auto"'; then
  CONF=$(systemctl show -p ExecStart --value scx-ferme | grep -o 'argv\[\]=[^;]*' | tr ' ' '\n' | grep '\.json$' | head -1)
  [ -n "$CONF" ] && printf '%s' "$ETAT" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(json.dumps([t["udid"].replace("-","").upper() for t in d.get("telephones",[]) if t.get("etat")=="prêt"]))' > "$(dirname "$CONF")/reprise.json" 2>/dev/null || true
  curl -s -m 60 -X POST -H 'Content-Type: application/json' -d '{{"tel":"*","duree":120}}' "http://127.0.0.1:8700/api/deverrouiller?jeton=$J" >/dev/null 2>&1 || true
fi
# Gardiens de WDA laissés en vie à l'arrêt (serveurs installés avant la 2.1.20, en KillMode=mixed : systemd les tuait
# avec la ferme, et les iPhones verrouillés finissaient « en panne », iOS refusant d'y relancer WDA)
if [ "$(systemctl show -p KillMode --value scx-ferme)" != process ]; then
  printf '[Service]\nKillMode=process\n' | sudo -n systemctl edit --stdin --drop-in=garder-wda scx-ferme >/dev/null 2>&1 \
    || echo "KillMode pas changé (systemd trop ancien) : les gardiens de WDA s'arrêtent avec la ferme"
fi
sudo -n systemctl stop scx-ferme
# remplacé, pas écrasé : les gardiens de WDA, restés en vie, tournent sur ce binaire (« Text file busy »)
cp "$B" "$B.avant-maj"; cp target/essai/scx "$B.nouveau" && mv -f "$B.nouveau" "$B"
sudo -n systemctl start scx-ferme
echo "FINI"
"#);
    dire("téléchargement du code", 2);
    // le WDA non signé livré avec l'app (paquet-mac.sh), envoyé avant le script qui le signe sur place
    if let Some(livre) = poste::ressources().map(|r| r.join("wda.ipa"))
        && let Ok(f) = std::fs::File::open(&livre)
    {
        let mut c = ssh(&m.hote);
        c.arg("mkdir -p ~/.cache && cat > ~/.cache/scx-wda-non-signe.ipa.envoi && mv ~/.cache/scx-wda-non-signe.ipa.envoi ~/.cache/scx-wda-non-signe.ipa");
        c.stdin(Stdio::from(f)).stdout(Stdio::null()).stderr(Stdio::null());
        let _ = tokio::time::timeout(Duration::from_secs(300), c.status()).await;
    }
    let mut c = ssh(&m.hote);
    c.arg(format!("bash -c {}", shell_quote(&script))).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut enfant = c.spawn().map_err(|e| e.to_string())?;
    let mut sortie = enfant.stdout.take().ok_or("ssh sans sortie")?;
    // Lignes coupées sur \n et \r (la barre de cargo se réécrit avec \r) : « ETAPE … » et « Building [==> ] 120/345 »
    // donnent l'avancement (téléchargement 0-10 %, compilation 10-95 %, redémarrage 95-100 %).
    let lire = async {
        use tokio::io::AsyncReadExt;
        let (mut tampon, mut morceau, mut lignes) = (Vec::new(), [0u8; 4096], Vec::<String>::new());
        let (mut dernier, mut total, mut compiles) = (0u32, 0u32, 0u32);
        loop {
            let n = sortie.read(&mut morceau).await.map_err(|e| e.to_string())?;
            if n == 0 { break; }
            for &o in &morceau[..n] {
                if o != b'\n' && o != b'\r' { tampon.push(o); continue; }
                let l = String::from_utf8_lossy(&tampon).trim().to_string();
                tampon.clear();
                if l.is_empty() { continue; }
                if let Some(e) = l.strip_prefix("ETAPE ") {
                    let pct = if e.starts_with("compilation") { 10 } else if e.starts_with("redémarrage") { 95 } else { 2 };
                    dernier = pct;
                    dire(e, pct);
                } else if let Some(n) = l.strip_prefix("TOTAL ") {
                    total = n.trim().parse().unwrap_or(0);
                    continue;
                } else if l.starts_with("Compiling ") && total > 0 {
                    compiles += 1;
                    let pct = (10 + 85 * compiles.min(total) / total).min(94);
                    if pct > dernier { dernier = pct; dire(&format!("compilation {compiles}/{total}"), pct); }
                } else if l.starts_with("Building") {
                    if let Some((f, t)) = l.split(']').nth(1).and_then(|r| r.trim().split(':').next()).and_then(|x| x.split_once('/')) {
                        if let (Ok(f), Ok(t)) = (f.trim().parse::<u32>(), t.trim().parse::<u32>()) {
                            let pct = (10 + 85 * f / t.max(1)).min(94);
                            if pct > dernier { dernier = pct; dire(&format!("compilation {f}/{t}"), pct); }
                        }
                    }
                    continue;
                }
                lignes.push(l);
                if lignes.len() > 40 { lignes.remove(0); }
            }
        }
        Ok::<_, String>(lignes)
    };
    let lignes = tokio::time::timeout(Duration::from_secs(1800), lire).await.map_err(|_| "mise à jour trop longue (30 min)".to_owned())??;
    let _ = enfant.wait().await;
    if let Some(e) = lignes.iter().find_map(|l| l.strip_prefix("ERREUR ")) {
        return Err(e.to_owned());
    }
    if !lignes.iter().any(|l| l == "FINI") {
        return Err(lignes.iter().rev().find(|l| l.contains("error")).or(lignes.last()).cloned().unwrap_or_else(|| "échec".into()));
    }
    dire("ferme relancée", 100);
    Ok(format!("{machine} est à jour : sa ferme redémarre"))
}

/// Retirer d'office les iPhones débranchés depuis plus de 10 min (non par défaut).
#[tauri::command]
async fn oublier_debranches(etat: tauri::State<'_, Etat>, machine: String, actif: bool) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "oublier_debranches", Some(json!({"actif": actif}))).await
}

/// Activer à distance le mode développeur des nouveaux iPhones (oui par défaut ; iOS le refuse si l'iPhone a un code).
#[tauri::command]
async fn mode_dev_auto(etat: tauri::State<'_, Etat>, machine: String, actif: bool) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "mode_dev_auto", Some(json!({"actif": actif}))).await
}

/// Raccourci « ios-scrcpy » de l'utilisateur : généré, signé avec le compte iCloud de ce Mac et ouvert dans
/// Raccourcis, d'où l'utilisateur copie son lien iCloud.
#[tauri::command]
async fn raccourci_creer() -> Result<Value, String> {
    let dossier = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".config/scx/raccourci");
    let f = tokio::task::spawn_blocking(move || raccourci::creer(&dossier)).await.map_err(|e| e.to_string())??;
    Ok(json!({"fichier": f}))
}

/// Lien iCloud du raccourci de l'utilisateur, rangé sur une ferme (vide : retiré) ; ses sessions l'installent.
#[tauri::command]
async fn raccourci_icloud(etat: tauri::State<'_, Etat>, machine: String, lien: String) -> Result<Value, String> {
    let lien = if lien.trim().is_empty() { String::new() } else { raccourci::lien(&lien).ok_or("Ce n'est pas un lien iCloud de raccourci (https://www.icloud.com/shortcuts/…)")? };
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "raccourci_icloud", Some(json!({"lien": lien}))).await
}

/// Wi-Fi de base des iPhones de cette ferme (nom vide : retiré). Le mot de passe est gardé sur le serveur, jamais
/// rendu par l'API ; chaque iPhone reçoit un profil qui lui fait rejoindre ce réseau tout seul.
#[tauri::command]
async fn wifi_ferme(etat: tauri::State<'_, Etat>, machine: String, nom: String, mdp: Option<String>) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    // sans mot de passe saisi : le serveur garde celui qu'il a pour ce réseau
    let corps = match mdp.filter(|m| !m.is_empty()) {
        Some(mdp) => json!({"nom": nom, "mdp": mdp}),
        None => json!({"nom": nom}),
    };
    etat.appel(&m, reqwest::Method::POST, "wifi", Some(corps)).await
}

/// Proxy du Wi-Fi des iPhones : celui du serveur (udid absent) ou celui d'un iPhone ; null le retire,
/// {"aucun": true} : sans proxy pour cet iPhone. Mot de passe absent : la ferme garde le sien.
#[tauri::command]
async fn wifi_proxy(etat: tauri::State<'_, Etat>, machine: String, udid: Option<String>, proxy: Value) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    let mut corps = json!({"proxy": proxy});
    if let Some(u) = udid.filter(|u| !u.is_empty()) {
        corps["udid"] = json!(u);
    }
    etat.appel(&m, reqwest::Method::POST, "wifi_proxy", Some(corps)).await
}

/// Remplacer WDA sur les iPhones de cette ferme quand le sien change (oui par défaut), ou seulement à la demande.
#[tauri::command]
async fn wda_maj_auto(etat: tauri::State<'_, Etat>, machine: String, actif: bool) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "wda_maj_auto", Some(json!({"actif": actif}))).await
}

/// Signer d'office les nouveaux iPhones de cette ferme (oui par défaut), ou seulement à la demande.
#[tauri::command]
async fn signer_auto(etat: tauri::State<'_, Etat>, machine: String, actif: bool) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "signer_auto", Some(json!({"actif": actif}))).await
}

/// Nouvel iPhone en attente d'accord : « adopter » (l'ajouter à la ferme) ou « ignorer » (pour toujours).
#[tauri::command]
async fn arrivee(etat: tauri::State<'_, Etat>, machine: String, udid: String, ajouter: bool) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, if ajouter { "adopter" } else { "ignorer" }, Some(json!({"udid": udid}))).await
}

/// Refait apparaître « Se fier » sur un nouvel iPhone (sa demande précédente a été fermée ou a expiré).
#[tauri::command]
async fn redemander_confiance(etat: tauri::State<'_, Etat>, machine: String, udid: String) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "redemander_confiance", Some(json!({"udid": udid}))).await
}

/// Mode vidéo d'un iPhone (wda, quicktime, coredevice, captures ; vide : celui de la ferme). Relance sa session.
#[tauri::command]
async fn video(etat: tauri::State<'_, Etat>, machine: String, tel: String, mode: String) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "video", Some(json!({"tel": tel, "mode": mode}))).await
}

/// Image par défaut d'une machine (iPhones sans choix propre, nouveaux iPhones), sans relancer les sessions.
#[tauri::command]
async fn video_defaut(etat: tauri::State<'_, Etat>, machine: String, mode: String) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "video_defaut", Some(json!({"mode": mode}))).await
}

/// Réglages du flux vidéo d'une machine (images/s, taille, débit…), appliqués tout de suite ou au prochain démarrage.
#[tauri::command]
async fn reglages_video(etat: tauri::State<'_, Etat>, machine: String, reglages: Value, appliquer: bool) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "reglages_video", Some(json!({"reglages": reglages, "appliquer": appliquer}))).await
}

// ---- ferme locale : les iPhones branchés sur ce Mac, servis par un LaunchAgent (127.0.0.1 seulement)
const AGENT_LOCAL: &str = "com.nunosint.scx-ferme";

fn plist_local() -> PathBuf {
    if cfg!(windows) {
        return maison().join("ios-ferme/active"); // Windows : simple marque « ferme activée » (poste::ferme)
    }
    maison().join(format!("Library/LaunchAgents/{AGENT_LOCAL}.plist"))
}

/// Le programme scx : à côté de l'app, sinon celui du dépôt (release puis essai).
fn scx_local() -> Option<PathBuf> {
    let mut essais = vec![];
    if let Ok(p) = std::env::var("SCX_BIN") {
        essais.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            essais.push(d.join(format!("scx{}", std::env::consts::EXE_SUFFIX)));
        }
    }
    essais.push(maison().join("ios-scrcpy/rust/target/release/scx"));
    essais.push(maison().join("ios-scrcpy/rust/target/essai/scx"));
    // le plus récent qui connaît « ferme » (une vieille compilation sans la ferme tournait en boucle)
    let mut bons: Vec<(std::time::SystemTime, PathBuf)> = essais
        .into_iter()
        .filter(|p| p.is_file())
        .filter(|p| poste::cmd_sync(p).args(["ferme", "--help"]).output().is_ok_and(|o| o.status.success()))
        .map(|p| (std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p))
        .collect();
    bons.sort_by(|a, b| b.0.cmp(&a.0));
    bons.into_iter().next().map(|(_, p)| p)
}

/// Chronométrage de l'interface (SCX_TRACE=1) : une ligne par étape dans ~/.config/scx/ui-trace.log
#[tauri::command]
fn trace_ui(texte: String) {
    if std::env::var("SCX_TRACE").is_err() {
        return;
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(maison().join(".config/scx/ui-trace.log")) {
        let _ = writeln!(f, "{texte}");
    }
}

/// Le programme scx existe (sans le lancer : appelé à chaque lecture des outils).
fn scx_local_rapide() -> bool {
    std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join(format!("scx{}", std::env::consts::EXE_SUFFIX)).is_file())).unwrap_or(false)
        || ["release", "essai"].iter().any(|p| maison().join(format!("ios-scrcpy/rust/target/{p}/scx")).is_file())
}

/// Installe l'environnement Python d'ios_scrcpy.py (V1 archivée) : ~/ios-scrcpy/archive/v1/.venv puis requirements.txt.
#[tauri::command]
async fn installer_python() -> Result<String, String> {
    let depot = maison().join("ios-scrcpy/archive/v1");
    if !depot.join("requirements.txt").is_file() {
        return Err("V1 introuvable : ~/ios-scrcpy/archive/v1 (git clone du projet dans ton dossier personnel)".into());
    }
    let venv = depot.join(".venv");
    if !venv.join("bin/python").is_file() {
        let o = poste::cmd("python3").args(["-m", "venv"]).arg(&venv).output().await.map_err(|e| format!("python3 introuvable : {e}"))?;
        if !o.status.success() {
            return Err(format!("création de l'environnement : {}", String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("")));
        }
    }
    let o = poste::cmd(venv.join("bin/python"))
        .args(["-m", "pip", "install", "--disable-pip-version-check", "-q", "-r"])
        .arg(depot.join("requirements.txt"))
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!("pip : {}", String::from_utf8_lossy(&o.stderr).lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("échec")));
    }
    Ok("installé".into())
}

/// Les dernières lignes du journal de la ferme locale (sans jeton).
fn fin_journal_local() -> String {
    let texte = std::fs::read_to_string(maison().join("ios-ferme/ferme.log")).unwrap_or_default();
    let lignes: Vec<&str> = texte.lines().filter(|l| !l.trim().is_empty()).collect();
    lignes[lignes.len().saturating_sub(3)..].join(" · ").split("jeton").next().unwrap_or_default().chars().take(300).collect()
}

fn uid() -> String {
    poste::cmd_sync("id").arg("-u").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default()
}

/// À l'ouverture de l'app : la ferme de ce Mac, si elle est activée (plist présent), démarre avec elle.
/// Déjà en marche : on n'y touche pas (pas de coupure des sessions).
fn demarrer_ferme_locale() {
    if !plist_local().is_file() {
        return;
    }
    std::thread::spawn(|| {
        // L'app qu'on vient de quitter arrête sa ferme, qui ferme ses sessions poliment (quelques secondes) : vue
        // encore active à l'ouverture, elle n'était pas relancée, puis s'arrêtait (plus de « Ce Mac »). On la
        // surveille 30 s et on la relance si elle s'arrête.
        for _ in 0..30 {
            if !agent_local_actif() {
                let _ = ferme_locale_sync(true);
                return;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
}

/// En quittant l'app : la ferme de ce Mac s'arrête avec elle (elle reste activée, et repart à la prochaine ouverture).
fn arreter_ferme_locale() {
    #[cfg(windows)]
    return poste::ferme::arreter();
    #[cfg(not(windows))]
    if plist_local().is_file() {
        let _ = poste::cmd_sync("launchctl").args(["bootout", &format!("gui/{}/{AGENT_LOCAL}", uid())]).output();
    }
}

fn agent_local_actif() -> bool {
    #[cfg(windows)]
    return poste::ferme::active();
    #[cfg(not(windows))]
    poste::cmd_sync("launchctl")
        .args(["print", &format!("gui/{}/{AGENT_LOCAL}", uid())])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[tauri::command]
async fn ferme_locale_etat() -> Value {
    tokio::task::spawn_blocking(ferme_locale_etat_sync).await.unwrap_or_default()
}
fn ferme_locale_etat_sync() -> Value {
    #[cfg(windows)]
    let service = poste::ferme::service();
    #[cfg(not(windows))]
    let service = false;
    json!({"active": agent_local_actif(), "service": service, "installee": plist_local().is_file() || (cfg!(windows) && agent_local_actif()),
           "config": maison().join("ios-ferme/ferme.json").is_file(), "journal": fin_journal_local()})
}

/// Active ou coupe la ferme de ce Mac. À l'activation : jeton et ferme.json créés s'ils manquent (les iPhones
/// listés dans « ignorer » ne sont jamais touchés), puis le LaunchAgent chargé et lancé. Elle vit avec l'app :
/// lancée à son ouverture (demarrer_ferme_locale), arrêtée quand on la quitte ; relancée seulement si elle plante.
#[tauri::command]
async fn ferme_locale(activer: bool) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || ferme_locale_sync(activer)).await.map_err(|e| e.to_string())?
}
/// `source` a été modifié après `cible`, ou `cible` n'existe pas.
fn plus_recent(source: &std::path::Path, cible: &std::path::Path) -> bool {
    let date = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    match (date(source), date(cible)) {
        (Some(s), Some(c)) => s > c,
        (s, _) => s.is_some(),
    }
}
fn ferme_locale_sync(activer: bool) -> Result<Value, String> {
    #[cfg(windows)]
    if poste::ferme::service() {
        return if activer { Ok(ferme_locale_etat_sync()) } else { Err("ce PC est un serveur : sa ferme se gère dans Paramètres › Serveurs, sur le poste qui l'a installée".into()) };
    }
    let dossier = maison().join("ios-ferme");
    let plist = plist_local();
    #[cfg(not(windows))]
    let domaine = format!("gui/{}", uid());
    #[cfg(not(windows))]
    let _ = poste::cmd_sync("launchctl").args(["bootout", &format!("{domaine}/{AGENT_LOCAL}")]).output();
    #[cfg(windows)]
    poste::ferme::arreter();
    if !activer {
        let _ = std::fs::remove_file(&plist);
        return Ok(ferme_locale_etat_sync());
    }
    let scx = scx_local().ok_or("programme scx introuvable (compile-le : cargo build --release -p scx)")?;
    std::fs::create_dir_all(&dossier).map_err(|e| e.to_string())?;
    let fichier_jeton = dossier.join("jeton-chef");
    let jeton = match std::fs::read_to_string(&fichier_jeton) {
        Ok(j) if !j.trim().is_empty() => j.trim().to_owned(),
        _ => {
            let mut octets = [0u8; 12];
            ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut octets).map_err(|e| e.to_string())?;
            let j: String = octets.iter().map(|b| format!("{b:02x}")).collect();
            std::fs::write(&fichier_jeton, &j).map_err(|e| e.to_string())?;
            j
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&fichier_jeton, std::fs::Permissions::from_mode(0o600));
    }
    let config = dossier.join("ferme.json");
    if !config.is_file() {
        let mut c = json!({
            // un iPhone branché entre dans la ferme, sans écran de validation
            "adopter_nouveaux": true, "ecoute": "127.0.0.1", "ignorer": [], "ouvrir_au_demarrage": true, "telephones": [],
            "options": ["--bundle", "com.nunosint.iphonecontrol.wda.xctrunner", "--garder-wda", "--verrouiller-a-la-fin"],
        });
        if maison().join(".config/ios-remote/code").is_file() {
            c["fichier_code"] = json!("~/.config/ios-remote/code");
        }
        std::fs::write(&config, serde_json::to_vec_pretty(&c).unwrap()).map_err(|e| e.to_string())?;
    }
    let journal = dossier.join("ferme.log");
    #[cfg(not(windows))]
    let echapper = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    // WDA copié hors de Documents : macOS demande l'accès à Documents à chaque nouvelle compilation de scx,
    // et la ferme restait bloquée derrière cette question
    let ipa = maison().join(".local/share/scx/wda.ipa");
    if let Ok(source) = std::fs::canonicalize(maison().join(".config/ios-scrcpy/wda.ipa")) {
        // jamais un ancien par-dessus celui que la ferme a signé depuis
        if plus_recent(&source, &ipa) {
            let _ = std::fs::create_dir_all(ipa.parent().unwrap());
            let _ = std::fs::copy(&source, &ipa);
        }
    } else if !ipa.is_file()
        && let Some(livre) = poste::ressources().map(|r| r.join("wda.ipa"))
        && livre.is_file()
    {
        // version téléchargée : le WDA livré sans signature, signé par la ferme une fois un compte Apple connecté
        // (sans compte, la ferme reste en CoreDevice)
        let _ = std::fs::create_dir_all(ipa.parent().unwrap());
        let _ = std::fs::copy(&livre, &ipa);
    }
    poser_image_dev();
    #[cfg(windows)]
    {
        poste::ferme::demarrer(&scx, &config, &ipa, &jeton, &journal)?;
        // elle doit tenir debout : sinon on dit pourquoi, et elle reste coupée
        std::thread::sleep(Duration::from_millis(1500));
        if !poste::ferme::active() {
            let _ = std::fs::remove_file(&plist);
            let fin = fin_journal_local();
            return Err(format!("La ferme de ce Mac ne démarre pas{}", if fin.is_empty() { String::new() } else { format!(" : {fin}") }));
        }
        std::fs::write(&plist, "").map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    {
    let contenu = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>{AGENT_LOCAL}</string>
  <key>ProgramArguments</key><array><string>{}</string><string>ferme</string><string>{}</string><string>--port</string><string>8700</string><string>--ecoute</string><string>127.0.0.1</string><string>--ipa-wda</string><string>{}</string></array>
  <key>EnvironmentVariables</key><dict><key>SCX_JETON</key><string>{}</string><key>PATH</key><string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string></dict>
  <key>RunAtLoad</key><false/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>StandardOutPath</key><string>{}</string>
  <key>StandardErrorPath</key><string>{}</string>
</dict></plist>
"#,
        echapper(&scx.to_string_lossy()),
        echapper(&config.to_string_lossy()),
        echapper(&ipa.to_string_lossy()),
        echapper(&jeton),
        echapper(&journal.to_string_lossy()),
        echapper(&journal.to_string_lossy())
    );
    if let Some(d) = plist.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&plist, contenu).map_err(|e| e.to_string())?;
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&plist, std::fs::Permissions::from_mode(0o600));
    }
    // journal neuf : les erreurs affichées sont celles de ce démarrage
    let _ = std::fs::write(&journal, "");
    let sortie = poste::cmd_sync("launchctl").args(["bootstrap", &domaine, &plist.to_string_lossy()]).output().map_err(|e| e.to_string())?;
    if !sortie.status.success() {
        return Err(format!("launchctl : {}", String::from_utf8_lossy(&sortie.stderr).trim()));
    }
    // RunAtLoad coupé (pas de ferme à l'ouverture de session sans l'app) : on la lance nous-mêmes
    let _ = poste::cmd_sync("launchctl").args(["kickstart", &format!("{domaine}/{AGENT_LOCAL}")]).output();
    // la ferme doit tenir debout : sinon on la coupe (pas de relance en boucle) et on dit pourquoi
    std::thread::sleep(Duration::from_millis(1500));
    let info = poste::cmd_sync("launchctl").args(["print", &format!("{domaine}/{AGENT_LOCAL}")]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    if !info.contains("state = running") {
        let _ = poste::cmd_sync("launchctl").args(["bootout", &format!("{domaine}/{AGENT_LOCAL}")]).output();
        let _ = std::fs::remove_file(&plist);
        let fin = fin_journal_local();
        return Err(format!("La ferme de ce Mac ne démarre pas{}", if fin.is_empty() { String::new() } else { format!(" : {fin}") }));
    }
    }
    Ok(ferme_locale_etat_sync())
}

/// Commande système sur un serveur, par SSH (liste fermée) : ferme, USB, tunnel, redémarrage.
#[tauri::command]
async fn serveur_action(machine: String, action: String) -> Result<String, String> {
    let m = self::machine(&machine)?;
    if m.hote.is_empty() {
        // Ce Mac : seulement la ferme (usbmuxd et le reste appartiennent à macOS)
        if cfg!(windows) && matches!(action.as_str(), "ferme_relancer" | "usb_relancer") {
            return ferme_locale(true).await.map(|_| "Ferme de ce Mac relancée".into());
        }
        let domaine = format!("gui/{}/{AGENT_LOCAL}", uid());
        let args: Vec<&str> = match action.as_str() {
            "ferme_relancer" | "usb_relancer" => vec!["kickstart", "-k", &domaine],
            "ferme_arreter" => return ferme_locale(false).await.map(|_| "Ferme de ce Mac arrêtée".into()),
            "ferme_demarrer" => return ferme_locale(true).await.map(|_| "Ferme de ce Mac démarrée".into()),
            _ => return Err("pas disponible pour ce Mac".into()),
        };
        let sortie = poste::cmd_sync("launchctl").args(&args).output().map_err(|e| e.to_string())?;
        return if sortie.status.success() { Ok("Ferme de ce Mac relancée".into()) } else { Err(String::from_utf8_lossy(&sortie.stderr).trim().to_owned()) };
    }
    if m.windows() {
        return serveur_windows::action(&m, &action).await;
    }
    let (commande, fait) = match action.as_str() {
        "ferme_relancer" => ("sudo -n systemctl restart scx-ferme", "Ferme relancée : les iPhones redémarrent un par un"),
        "ferme_arreter" => ("sudo -n systemctl stop scx-ferme", "Ferme arrêtée"),
        "ferme_demarrer" => ("sudo -n systemctl start scx-ferme", "Ferme démarrée"),
        // usbmuxd d'abord, puis le tunnel go-ios qui en dépend, puis la ferme qui rouvre ses sessions
        "usb_relancer" => (
            "sudo -n systemctl restart usbmuxd && sleep 2 && (sudo -n systemctl restart ios-tunnel 2>/dev/null || true) && sudo -n systemctl restart scx-ferme",
            "USB relancé (usbmuxd, tunnel, ferme)",
        ),
        "tunnel_relancer" => ("sudo -n systemctl restart ios-tunnel", "Tunnel des iPhones relancé"),
        "redemarrer" => ("sudo -n systemctl reboot", "Serveur en cours de redémarrage (1 à 2 min)"),
        "eteindre" => ("sudo -n systemctl poweroff", "Serveur en cours d'extinction"),
        _ => return Err("action inconnue".into()),
    };
    let sortie = tokio::time::timeout(Duration::from_secs(60), ssh(&m.hote).arg(commande).output())
        .await
        .map_err(|_| format!("{} ne répond pas en SSH", m.nom))?
        .map_err(|e| e.to_string())?;
    // le redémarrage coupe la liaison SSH : ce n'est pas une erreur
    if !sortie.status.success() && action != "redemarrer" && action != "eteindre" {
        let err = String::from_utf8_lossy(&sortie.stderr);
        return Err(format!("{} : {}", m.nom, err.trim().lines().last().unwrap_or("échec")));
    }
    Ok(fait.into())
}

/// Boîte à outils de la fiche : apps, presse-papiers (avec celui du Mac), rotation, position, redémarrage, préparation.
#[tauri::command]
async fn outil_tel(etat: tauri::State<'_, Etat>, machine: String, tel: String, op: String, params: Option<Value>) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    let mut corps = params.unwrap_or_else(|| json!({}));
    corps["tel"] = json!(tel);
    match op.as_str() {
        "redemarrer" => return etat.appel(&m, reqwest::Method::POST, "redemarrer_tel", Some(corps)).await,
        "preparer" => return etat.appel(&m, reqwest::Method::POST, "preparer", Some(corps)).await,
        // presse-papiers de l'iPhone → celui du Mac
        "presse_vers_mac" => {
            corps["op"] = json!("presse_lire");
            let v = etat.appel(&m, reqwest::Method::POST, "outil", Some(corps)).await?;
            let texte = v["texte"].as_str().unwrap_or_default().to_owned();
            poste::ecrire_presse(&texte)?;
            return Ok(json!({"ok": true, "message": if texte.is_empty() { "Presse-papiers de l'iPhone vide".to_owned() } else { format!("Copié sur le Mac ({} caractères)", texte.chars().count()) }}));
        }
        // presse-papiers du Mac → celui de l'iPhone
        "presse_vers_tel" => {
            let presse = poste::lire_presse()?;
            corps["op"] = json!("presse_ecrire");
            corps["texte"] = json!(presse);
        }
        "apps" | "icones" | "journal" | "reseau" | "ouvrir_url" | "connectivite" | "raccourci" | "raccourci_installer" | "raccourci_etat" | "wifi_installer" | "wifi_etat" | "maj_wda" | "lancer" | "fermer_app" | "tourner" | "position" | "glisser" | "texte" => corps["op"] = json!(op),
        _ => return Err("outil inconnu".into()),
    }
    etat.appel(&m, reqwest::Method::POST, "outil", Some(corps)).await
}

/// Capture d'écran en pleine résolution, enregistrée sur le Bureau ; rend le chemin du fichier.
#[tauri::command]
async fn capture_tel(app: tauri::AppHandle, etat: tauri::State<'_, Etat>, machine: String, tel: String) -> Result<String, String> {
    let (_, octets) = etat.octets(&self::machine(&machine)?, "capture", &tel).await?;
    let propre: String = tel.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect();
    // le vrai Bureau : sous Windows, OneDrive le déplace souvent
    let dossier = tauri::Manager::path(&app).desktop_dir().unwrap_or_else(|_| maison().join("Desktop"));
    let chemin = dossier.join(format!("{propre} {}.png", chrono_local()));
    std::fs::write(&chemin, octets).map_err(|e| e.to_string())?;
    Ok(chemin.to_string_lossy().into_owned())
}

fn chrono_local() -> String {
    chrono::Local::now().format("%Y-%m-%d à %H.%M.%S").to_string()
}

/// Dernière version publiée sur GitHub : (numéro, noms des fichiers). La page web sert de secours : l'API refuse après
/// 60 demandes par heure et par adresse, partagées avec tous ceux qui sortent par la même (VPN, proxy, 4G).
async fn derniere_version() -> Result<(String, Option<Vec<String>>), String> {
    let client = reqwest::Client::new();
    let api = async {
        let r = client.get("https://api.github.com/repos/nunosint/ios-scrcpy/releases/latest").header("User-Agent", "ios-scrcpy")
            .header("Accept", "application/vnd.github+json").timeout(Duration::from_secs(8)).send().await.map_err(|e| e.without_url().to_string())?;
        if !r.status().is_success() {
            return Err(format!("HTTP {}", r.status().as_u16()));
        }
        let v: Value = r.json().await.map_err(|e| e.to_string())?;
        let tag = v["tag_name"].as_str().filter(|t| !t.is_empty()).ok_or("réponse sans version")?.trim_start_matches('v').to_owned();
        Ok::<_, String>((tag, Some(v["assets"].as_array().into_iter().flatten().filter_map(|a| a["name"].as_str().map(str::to_owned)).collect())))
    };
    let refus = match api.await {
        Ok(v) => return Ok(v),
        Err(e) => e,
    };
    let r = client.get("https://github.com/nunosint/ios-scrcpy/releases/latest").header("User-Agent", "ios-scrcpy").timeout(Duration::from_secs(12)).send().await
        .map_err(|e| format!("GitHub injoignable : {}", e.without_url()))?;
    // la page redirige vers …/releases/tag/vX.Y.Z
    version_de_page(r.url().path()).map(|v| (v, None)).ok_or_else(|| format!("GitHub ne donne pas la dernière version (API : {refus} ; page : HTTP {})", r.status().as_u16()))
}
fn version_de_page(chemin: &str) -> Option<String> {
    let v = chemin.rsplit_once("/releases/tag/")?.1.trim_start_matches('v');
    (!v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.')).then(|| v.to_owned())
}
fn plus_recente(tag: &str, actuelle: &str) -> bool {
    let nombres = |x: &str| x.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    nombres(tag) > nombres(actuelle)
}
fn lien_publie(version: &str, fichier: &str) -> String {
    format!("https://github.com/nunosint/ios-scrcpy/releases/download/v{version}/{fichier}")
}

/// Une version plus récente que la nôtre est-elle publiée ? Err : la raison pour laquelle on ne sait pas.
#[tauri::command]
async fn verifier_maj() -> Result<Value, String> {
    let actuelle = env!("CARGO_PKG_VERSION");
    let (tag, fichiers) = derniere_version().await.inspect_err(|e| aide::noter(&format!("mise à jour : {e}")))?;
    let disponible = plus_recente(&tag, actuelle);
    aide::noter(&format!("mise à jour : version {actuelle}, dernière publiée {tag}"));
    if !disponible {
        return Ok(json!({"disponible": false, "actuelle": actuelle}));
    }
    let page = format!("https://github.com/nunosint/ios-scrcpy/releases/tag/v{tag}");
    let paquet = if cfg!(target_os = "macos") { "ios-scrcpy-mac.zip" } else { INSTALLATEUR_WINDOWS };
    let publie = cfg!(any(target_os = "macos", windows)) && fichiers.is_none_or(|f| f.iter().any(|n| n == paquet));
    Ok(json!({"disponible": true, "version": tag, "actuelle": actuelle, "url": if publie { lien_publie(&tag, paquet) } else { page.clone() }, "page": page}))
}

/// Le fichier d'installation Windows d'une version publiée
const INSTALLATEUR_WINDOWS: &str = "ios-scrcpy-windows-setup.exe";

/// Où mettre la nouvelle app : à la place de celle-ci, sauf si macOS la fait tourner depuis une copie temporaire
/// (« App Translocation » : app ouverte depuis Téléchargements sans être déplacée) ; alors dans /Applications.
fn cible_maj_app(bundle: &std::path::Path) -> PathBuf {
    if bundle.to_string_lossy().contains("/AppTranslocation/") || bundle.extension().and_then(|e| e.to_str()) != Some("app") {
        PathBuf::from("/Applications/ios-scrcpy.app")
    } else {
        bundle.to_path_buf()
    }
}

/// Somme SHA-256 d'un fichier dans un SHA256SUMS.txt (« somme  nom »)
fn somme_attendue(sommes: &str, nom: &str) -> Option<String> {
    sommes.lines().find_map(|l| {
        let mut p = l.split_whitespace();
        let (somme, fichier) = (p.next()?, p.next()?);
        (fichier.trim_start_matches('*') == nom).then(|| somme.to_lowercase())
    })
}

/// Met l'app à jour depuis la dernière version publiée : télécharge ios-scrcpy-mac.zip, vérifie sa somme SHA-256,
/// le décompresse, puis un petit script remplace l'app une fois celle-ci quittée et la rouvre. La ferme de ce Mac
/// s'arrête avec l'app et repart avec la nouvelle (son plist est réécrit au lancement, avec le nouveau scx).
#[tauri::command]
async fn mettre_a_jour_app(app: tauri::AppHandle) -> Result<Value, String> {
    use tauri::Emitter;
    if !cfg!(any(target_os = "macos", windows)) {
        return Err("mise à jour dans l'app : seulement sur Mac et Windows".into());
    }
    let paquet = if cfg!(windows) { INSTALLATEUR_WINDOWS } else { "ios-scrcpy-mac.zip" };
    let dire = |texte: &str, pct: u32| { let _ = app.emit("maj_app", json!({"texte": texte, "pct": pct})); };
    let client = reqwest::Client::new();
    let demander = |url: &str| client.get(url).header("User-Agent", "ios-scrcpy");
    dire("recherche de la version", 0);
    let (version, fichiers) = derniere_version().await?;
    if fichiers.is_some_and(|f| [paquet, "SHA256SUMS.txt"].iter().any(|n| !f.iter().any(|x| x == n))) {
        return Err(format!("la version {version} n'a pas {paquet} et SHA256SUMS.txt"));
    }
    let (url_zip, url_sommes) = (lien_publie(&version, paquet), lien_publie(&version, "SHA256SUMS.txt"));
    aide::noter(&format!("mise à jour vers {version} : téléchargement"));
    let dossier = if cfg!(windows) { std::env::temp_dir().join("ios-scrcpy-maj") } else { maison().join("Library/Caches/com.nunosint.scx/maj-app") };
    let _ = std::fs::remove_dir_all(&dossier);
    std::fs::create_dir_all(&dossier).map_err(|e| e.to_string())?;
    // téléchargement par morceaux, avec l'avancement
    let mut r = demander(&url_zip).timeout(Duration::from_secs(600)).send().await.and_then(|r| r.error_for_status()).map_err(|e| format!("téléchargement : {e}"))?;
    let total = r.content_length().unwrap_or(0);
    let zip = dossier.join(paquet);
    let mut f = std::fs::File::create(&zip).map_err(|e| e.to_string())?;
    let (mut recu, mut dernier) = (0u64, u32::MAX);
    while let Some(morceau) = r.chunk().await.map_err(|e| format!("téléchargement : {e}"))? {
        std::io::Write::write_all(&mut f, &morceau).map_err(|e| e.to_string())?;
        recu += morceau.len() as u64;
        let pct = if total > 0 { (recu * 85 / total) as u32 } else { 40 };
        if pct != dernier {
            dernier = pct;
            dire(&format!("téléchargement de la {version}"), pct);
        }
    }
    drop(f);
    dire("vérification", 88);
    let sommes = demander(&url_sommes).timeout(Duration::from_secs(30)).send().await.and_then(|r| r.error_for_status()).map_err(|e| e.to_string())?
        .text().await.map_err(|e| e.to_string())?;
    let attendue = somme_attendue(&sommes, paquet).ok_or_else(|| format!("SHA256SUMS.txt ne donne pas la somme de {paquet}"))?;
    let obtenue = poste::sha256(&zip).map_err(|e| e.to_string())?;
    if obtenue != attendue {
        return Err("le fichier téléchargé ne correspond pas à sa somme SHA-256 : rien n'a été changé".into());
    }
    if cfg!(windows) {
        // l'installateur silencieux attend la fin de l'app, remplace les fichiers et la rouvre
        poste::cmd_sync(&zip).args(["/S", "/RELANCER"]).stdin(Stdio::null()).spawn().map_err(|e| e.to_string())?;
        dire("redémarrage de l'app", 100);
        let quitter = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1200));
            quitter.exit(0);
        });
        return Ok(json!({"version": version, "cible": "", "deplacee": false}));
    }
    dire("décompression", 92);
    let extrait = dossier.join("extrait");
    let sortie = poste::cmd_sync("ditto").args(["-x", "-k"]).arg(&zip).arg(&extrait).output().map_err(|e| e.to_string())?;
    let neuve = extrait.join("ios-scrcpy.app");
    if !sortie.status.success() || !neuve.join("Contents/MacOS/ios-scrcpy").is_file() {
        return Err(format!("décompression ratée : {}", String::from_utf8_lossy(&sortie.stderr).trim()));
    }
    let lue = plist::Value::from_file(neuve.join("Contents/Info.plist")).ok()
        .and_then(|p| p.as_dictionary()?.get("CFBundleShortVersionString")?.as_string().map(str::to_owned)).unwrap_or_default();
    if lue != version {
        return Err(format!("l'app téléchargée annonce la version « {lue} » au lieu de {version} : rien n'a été changé"));
    }
    let _ = poste::cmd_sync("xattr").args(["-dr", "com.apple.quarantine"]).arg(&neuve).output();
    let bundle = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.parent()?.parent()?.to_path_buf())).ok_or("emplacement de l'app inconnu")?;
    let cible = cible_maj_app(&bundle);
    // droit d'écrire à côté de la cible (sinon le script échouerait une fois l'app quittée)
    let parent = cible.parent().ok_or("emplacement de l'app inconnu")?;
    let essai = parent.join(".ios-scrcpy-maj-essai");
    if std::fs::write(&essai, b"").is_err() {
        return Err(format!("pas le droit d'écrire dans {} : remplace l'app à la main", parent.display()));
    }
    let _ = std::fs::remove_file(&essai);
    let script = dossier.join("remplacer.sh");
    std::fs::write(&script, r#"#!/bin/bash
# attend que l'app soit quittée, met la nouvelle à sa place (l'ancienne remise si ça rate), puis l'ouvre
PID=$1; NEUVE=$2; CIBLE=$3
for i in $(seq 1 150); do kill -0 "$PID" 2>/dev/null || break; sleep 0.2; done
rm -rf "$CIBLE.ancienne"
[ -e "$CIBLE" ] && { mv "$CIBLE" "$CIBLE.ancienne" || { open "$CIBLE"; exit 1; }; }
if mv "$NEUVE" "$CIBLE"; then rm -rf "$CIBLE.ancienne"; else mv "$CIBLE.ancienne" "$CIBLE"; fi
open "$CIBLE"
"#).map_err(|e| e.to_string())?;
    poste::cmd_sync("/bin/bash").arg(&script).arg(std::process::id().to_string()).arg(&neuve).arg(&cible)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().map_err(|e| e.to_string())?;
    dire("redémarrage de l'app", 100);
    let quitter = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1200));
        quitter.exit(0);
    });
    Ok(json!({"version": version, "cible": cible.to_string_lossy(), "deplacee": cible != bundle}))
}

// ----- Connexion par identifiant Apple (comme Xcode) -----

use scx_apple::identifiant as aid;

#[tauri::command]
fn apple_id_etat() -> Value {
    let mut v = aid::etat_local();
    v["possible"] = serde_json::json!(cfg!(target_os = "macos")); // ailleurs, pas de données d'appareil pour Apple
    v
}

/// Connexion : le mot de passe ne fait que passer. Quand Apple veut un code, l'app reçoit l'évènement
/// « apple_2fa » et répond par apple_id_2fa.
#[tauri::command]
async fn apple_id_connecter(app: tauri::AppHandle, etat: tauri::State<'_, Etat>, email: String, mot_de_passe: String) -> Result<Value, String> {
    use tauri::Emitter;
    let attente = etat.apple_2fa.clone();
    let r = aid::connecter(email.trim(), &mot_de_passe, move |demande| {
        let (tx, rx) = tokio::sync::oneshot::channel();
        *attente.lock().unwrap() = Some(tx);
        let _ = app.emit("apple_2fa", &demande);
        async move { rx.await.unwrap_or(aid::Reponse2fa::Annuler) }
    })
    .await;
    drop(mot_de_passe);
    r.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn apple_id_2fa(etat: tauri::State<'_, Etat>, reponse: aid::Reponse2fa) -> Result<(), String> {
    let tx = etat.apple_2fa.lock().unwrap().take().ok_or("aucune connexion n'attend de code")?;
    tx.send(reponse).map_err(|_| "la connexion s'est arrêtée".to_owned())
}

#[tauri::command]
fn apple_id_deconnecter() -> Result<(), String> {
    aid::deconnecter().map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn apple_id_equipes() -> Result<Value, String> {
    aid::equipes().await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn apple_id_choisir_equipe(id: String) -> Result<(), String> {
    aid::choisir_equipe(&id).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn apple_id_certificats() -> Result<Value, String> {
    aid::certificats().await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn apple_id_creer_certificat() -> Result<Value, String> {
    aid::creer_certificat().await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn apple_id_appareils() -> Result<Value, String> {
    aid::appareils().await.map_err(|e| format!("{e:#}"))
}

/// Inscrit les iPhones donnés (udid, nom) puis refait le profil de WDA.
#[tauri::command]
async fn apple_id_inscrire_et_profil(iphones: Vec<(String, String)>) -> Result<Value, String> {
    let ajouts = aid::inscrire(&iphones).await.map_err(|e| format!("{e:#}"))?;
    let profil = aid::profil_wda().await.map_err(|e| format!("{e:#}"))?;
    Ok(json!({"ajouts": ajouts, "profil": profil}))
}

/// Montre un fichier dans le Finder.
#[tauri::command]
fn montrer_fichier(chemin: String) -> Result<(), String> {
    if !chemin.starts_with(&*maison().to_string_lossy()) {
        return Err("chemin refusé".into());
    }
    poste::montrer(&chemin)
}

/// Setup des iPhones d'une machine : état complet (« lire ») ou action (voir setup::servir dans scx-ferme).
#[tauri::command]
async fn setup(etat: tauri::State<'_, Etat>, machine: String, action: String, corps: Option<Value>) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    match action.as_str() {
        "lire" => etat.appel(&m, reqwest::Method::GET, "setup", None).await,
        "modele" | "lancer" | "arreter" | "passer" | "apps" | "copier" => {
            etat.appel(&m, reqwest::Method::POST, &format!("setup_{action}"), Some(corps.unwrap_or_else(|| json!({})))).await
        }
        _ => Err("action inconnue".into()),
    }
}

/// L'écran d'un iPhone au moment où une étape du setup a échoué (tel : « UDID/étape »), en data: URL.
#[tauri::command]
async fn setup_image(etat: tauri::State<'_, Etat>, machine: String, tel: String) -> Result<String, String> {
    use base64::Engine;
    let (type_, octets) = etat.octets(&self::machine(&machine)?, "setup_image", &tel).await?;
    Ok(format!("data:{type_};base64,{}", base64::engine::general_purpose::STANDARD.encode(octets)))
}

/// Relance USB automatique d'un iPhone branché qui se vide, sous un seuil de batterie.
#[tauri::command]
async fn relance_decharge(etat: tauri::State<'_, Etat>, machine: String, active: bool, seuil: f64) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "relance_decharge", Some(json!({"active": active, "seuil": seuil}))).await
}

/// Délai sans personne avant de reverrouiller les iPhones d'une machine (0 : jamais).
#[tauri::command]
async fn repos(etat: tauri::State<'_, Etat>, machine: String, secondes: f64) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "repos", Some(json!({"secondes": secondes}))).await
}

/// Même mode vidéo pour tous les iPhones d'une machine (relance leurs sessions).
#[tauri::command]
async fn video_tous(etat: tauri::State<'_, Etat>, machine: String, mode: String) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "video_tous", Some(json!({"mode": mode}))).await
}

/// Proxy 4G d'un iPhone : ouvert ou fermé (actif), ou son adresse IP relue (verifier) ; rend de quoi s'y connecter.
#[tauri::command]
async fn proxy_4g(etat: tauri::State<'_, Etat>, machine: String, tel: String, actif: Option<bool>, verifier: Option<bool>) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "proxy_4g", Some(json!({"tel": tel, "actif": actif, "verifier": verifier}))).await
}

/// Tunnel d'un iPhone : tout son Wi-Fi par un proxy (posé ou changé), son adresse IP relue, ou retiré.
#[tauri::command]
async fn tunnel(etat: tauri::State<'_, Etat>, machine: String, tel: String, proxy: Option<Value>, verifier: Option<bool>, maj: Option<bool>, retirer: Option<bool>) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    let mut corps = json!({"tel": tel, "verifier": verifier, "maj": maj, "retirer": retirer});
    if let Some(p) = proxy {
        corps["proxy"] = p;
    }
    etat.appel(&m, reqwest::Method::POST, "tunnel", Some(corps)).await
}

/// Nouveau nom d'un iPhone (ferme.json de sa machine).
#[tauri::command]
async fn renommer(etat: tauri::State<'_, Etat>, machine: String, tel: String, nom: String) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    etat.appel(&m, reqwest::Method::POST, "renommer", Some(json!({"tel": tel, "nom": nom}))).await
}

/// Adresse locale de la page en direct d'un iPhone (vidéo H.264 et doigt), affichée dans la fiche. Sur un
/// serveur, elle passe par un tunnel SSH vers le port de la session : rien n'est ouvert sur le réseau.
#[tauri::command]
async fn direct(etat: tauri::State<'_, Etat>, machine: String, url: String, port: Option<u16>) -> Result<String, String> {
    let m = self::machine(&machine)?;
    let u = reqwest::Url::parse(&url).map_err(|e| e.to_string())?;
    // le port de la session donné par la ferme ; celui de l'adresse peut être un autre (Tailscale Serve en https)
    let port = port.or(u.port()).ok_or("adresse sans port")?;
    let jeton = u.query_pairs().find(|(k, _)| k == "jeton").map(|(_, v)| v.into_owned()).unwrap_or_default();
    if m.hote.is_empty() {
        return Ok(format!("http://127.0.0.1:{port}/?jeton={jeton}&fenetre&integre"));
    }
    let cle = format!("{}:{port}", m.nom);
    let mut directs = etat.directs.lock().await;
    if let Some(avant) = u.port().filter(|p| *p != port) {
        // l'adresse publique (Tailscale Serve) servait de port avant que la ferme donne celui de la session
        let cle_avant = format!("{}:{avant}", m.nom);
        if let Some((_, mut ssh)) = directs.remove(&cle_avant) {
            let _ = ssh.start_kill();
        }
    }
    if let Some((local, ssh)) = directs.get_mut(&cle) {
        if ssh.try_wait().ok().flatten().is_none() {
            return Ok(format!("http://127.0.0.1:{local}/?jeton={jeton}&fenetre&integre"));
        }
    }
    directs.remove(&cle); // mort : le Mac a changé de réseau
    drop(directs); // les autres écrans s'ouvrent en même temps
    let local = port_libre()?;
    let mut tunnel = ssh(&m.hote)
        .args(["-N", "-o", "ExitOnForwardFailure=yes", "-L", &format!("{local}:127.0.0.1:{port}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("tunnel SSH impossible : {e}"))?;
    for _ in 0..40 {
        if tokio::net::TcpStream::connect(("127.0.0.1", local)).await.is_ok() {
            etat.directs.lock().await.insert(cle, (local, tunnel));
            return Ok(format!("http://127.0.0.1:{local}/?jeton={jeton}&fenetre&integre"));
        }
        if !matches!(tunnel.try_wait(), Ok(None)) {
            break; // ssh a abandonné
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Err(format!("tunnel SSH vers {} pas ouvert", m.hote))
}

/// Lien de la version web de l'app sur cette ferme (servie par la ferme, /app/), jeton compris.
#[tauri::command]
async fn lien_web(etat: tauri::State<'_, Etat>, machine: String) -> Result<String, String> {
    let m = self::machine(&machine)?;
    let ferme = etat.appel(&m, reqwest::Method::GET, "ferme", None).await?;
    let site = ferme["site"].as_str().ok_or("cette ferme ne sert pas de version web (mets-la à jour, ou ouvre son API au réseau)")?;
    let l = etat.liaison(&m).await?;
    Ok(format!("{site}#jeton={}", l.jeton))
}

/// Image de l'écran d'un iPhone prêt, en data: URL.
#[tauri::command]
async fn vignette(etat: tauri::State<'_, Etat>, machine: String, tel: String) -> Result<String, String> {
    use base64::Engine;
    let (type_, octets) = etat.octets(&self::machine(&machine)?, "vignette", &tel).await?;
    Ok(format!("data:{type_};base64,{}", base64::engine::general_purpose::STANDARD.encode(octets)))
}

/// Détails d'un iPhone (stockage, batterie, Wi-Fi…) lus par sa session.
#[tauri::command]
async fn infos(etat: tauri::State<'_, Etat>, machine: String, tel: String) -> Result<Value, String> {
    let m = self::machine(&machine)?;
    let l = etat.liaison(&m).await?;
    let rep = etat
        .http
        .get(format!("http://127.0.0.1:{}/api/infos", l.port))
        .query(&[("jeton", l.jeton.as_str()), ("tel", tel.as_str())])
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(erreur_propre)?;
    rep.json().await.map_err(erreur_propre)
}

/// Ce qui est prêt sur ce poste : ssh, compte Apple, certificat de signature.
#[tauri::command]
async fn outils() -> Value {
    async fn ok(c: &std::ffi::OsStr, a: &[&str]) -> bool {
        poste::cmd(c).args(a).stdout(Stdio::null()).stderr(Stdio::null()).status().await.is_ok_and(|s| s.success())
    }
    // Pour les iPhones branchés sur ce poste : l'environnement Python d'ios_scrcpy.py (pymobiledevice3) et go-ios (WDA)
    let depot = maison().join("ios-scrcpy/archive/v1");
    let python = depot.join(".venv/bin/python");
    let goios_maison = maison().join("bin/ios");
    let (ssh, pmd3, goios, python3) = tokio::join!(
        ok("ssh".as_ref(), &["-V"]),
        async { python.is_file() && ok(python.as_os_str(), &["-c", "import pymobiledevice3"]).await },
        async { ok("ios".as_ref(), &["version"]).await || ok(goios_maison.as_os_str(), &["version"]).await },
        ok("python3".as_ref(), &["--version"]),
    );
    json!({
        "ssh": ssh,
        "local": {
            "script": depot.join("ios_scrcpy.py").is_file(),
            "python3": python3,
            "pymobiledevice3": pmd3,
            "goios": goios,
            "scx": scx_local_rapide(),
            // Windows : sans le service d'Apple (usbmuxd, port 27015), aucun iPhone branché n'est vu
            "pilote_apple": !cfg!(windows) || tokio::time::timeout(Duration::from_secs(1), tokio::net::TcpStream::connect(("127.0.0.1", 27015))).await.is_ok_and(|r| r.is_ok()),
        },
        "apple": scx_apple::Config::lire().is_ok(),
        "signature": scx_apple::dossier_signature().join("cle.pem").exists(),
        "serveurs": lire_machines().len(),
    })
}

/// Windows : installe le service USB d'Apple s'il manque (Windows demande l'accord de l'utilisateur).
#[tauri::command]
async fn installer_pilote_apple() -> Result<String, String> {
    let script = poste::ressources().map(|r| r.join("pilote-apple.ps1")).filter(|f| cfg!(windows) && f.is_file()).ok_or("seulement dans l'app Windows installée")?;
    let o = tokio::time::timeout(Duration::from_secs(600), poste::cmd("powershell").args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(script).output())
        .await
        .map_err(|_| "installation trop longue")?
        .map_err(|e| e.to_string())?;
    let sortie = String::from_utf8_lossy(&o.stdout);
    let fin = sortie.trim().lines().last().unwrap_or("échec").trim_start_matches("ERREUR ").to_owned();
    if o.status.success() { Ok(fin) } else { Err(fin) }
}

/// Enregistre la clé d'API Apple déposée : copiée dans ~/.config/scx (lisible par toi seul), vérifiée chez Apple.
#[tauri::command]
async fn configurer_apple(chemin: String, emetteur: String, id: Option<String>) -> Result<Value, String> {
    let source = PathBuf::from(chemin.trim());
    let id = id
        .filter(|i| !i.trim().is_empty())
        .or_else(|| source.file_stem().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("AuthKey_")).map(str::to_owned))
        .ok_or("identifiant de clé introuvable dans le nom du fichier : renseigne-le")?;
    let emetteur = emetteur.trim().to_owned();
    if emetteur.len() < 30 {
        return Err("émetteur attendu : l'UUID affiché en haut de la page des clés".into());
    }
    let dossier = maison().join(".config/scx");
    std::fs::create_dir_all(&dossier).map_err(|e| e.to_string())?;
    let cible = dossier.join(format!("AuthKey_{id}.p8"));
    if source != cible {
        std::fs::copy(&source, &cible).map_err(|e| format!("clé illisible : {e}"))?;
    }
    #[cfg(unix)]
    let _ = std::fs::set_permissions(&cible, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    let config = scx_apple::Config { cle_id: id, emetteur, fichier_cle: cible };
    let apple = scx_apple::Apple::nouveau(config.clone()).map_err(|e| format!("{e:#}"))?;
    let inscrits = apple.appareils().await.map_err(|e| format!("{e:#}"))?.len();
    let equipe = apple.equipe().await.ok().flatten();
    config.ecrire().map_err(|e| format!("{e:#}"))?;
    Ok(json!({"inscrits": inscrits, "limite": scx_apple::LIMITE_IPHONES, "equipe": equipe}))
}

#[tauri::command]
async fn creer_certificat() -> Result<Value, String> {
    let apple = scx_apple::Apple::depuis_config().map_err(|e| format!("{e:#}"))?;
    let c = apple.creer_certificat().await.map_err(|e| format!("{e:#}"))?;
    Ok(json!({"nom": c.nom, "expire": c.expire}))
}

/// Enregistre le code commun des iPhones sur une machine (fichier lisible par son seul compte).
/// Le code passe par l'entrée standard de ssh : il n'apparaît ni dans une commande ni dans un journal.
#[tauri::command]
async fn definir_code(machine: String, fichier: String, code: String) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphanumeric()) || code.len() > 32 {
        return Err("code attendu : chiffres (ou lettres), 32 au plus".into());
    }
    // C:\… : serveur Windows, ou ce PC
    let absolu = fichier.starts_with('/') || (fichier.as_bytes().get(1) == Some(&b':') && fichier.starts_with(|c: char| c.is_ascii_alphabetic()));
    if !absolu || fichier.contains(['\'', '"', '$', '`', ';', '\n']) {
        return Err("chemin du fichier de code inattendu".into());
    }
    let m = self::machine(&machine)?;
    if m.hote.is_empty() {
        let chemin = fichier.strip_prefix("~/").map(|r| maison().join(r)).unwrap_or(PathBuf::from(&fichier));
        std::fs::create_dir_all(chemin.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&chemin, &code).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        let _ = std::fs::set_permissions(&chemin, std::os::unix::fs::PermissionsExt::from_mode(0o600));
        return Ok(());
    }
    let mut enfant = ssh(&m.hote)
        // Le chemin vient de la ferme (absolu) ; les guillemets simples y sont refusés plus haut.
        .arg(if m.windows() { serveur_windows::commande(&serveur_windows::ecrire_secret(&fichier)) } else { format!("umask 077; mkdir -p \"$(dirname '{fichier}')\" && cat > '{fichier}'") })
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    enfant.stdin.take().unwrap().write_all(code.as_bytes()).await.map_err(|e| e.to_string())?;
    let sortie = enfant.wait_with_output().await.map_err(|e| e.to_string())?;
    if !sortie.status.success() {
        return Err(format!("SSH : {}", String::from_utf8_lossy(&sortie.stderr).trim()));
    }
    Ok(())
}

/// Textes du menu de l'icône près de l'heure (Windows), dans la langue de l'app.
#[tauri::command]
fn menu_icone(app: tauri::AppHandle, ouvrir: String, quitter: String) -> Result<(), String> {
    #[cfg(windows)]
    icone::textes(&app, &ouvrir, &quitter).map_err(|e| e.to_string())?;
    let _ = (app, ouvrir, quitter);
    Ok(())
}

#[tauri::command]
fn serveurs() -> Vec<Machine> {
    lire_machines()
}

/// Ajoute un serveur après avoir vérifié qu'on y entre par SSH et qu'une ferme y tourne.
#[tauri::command]
async fn ajouter_serveur(etat: tauri::State<'_, Etat>, nom: String, hote: String) -> Result<Value, String> {
    let (nom, hote) = (nom.trim().to_owned(), hote.trim().to_owned());
    if nom.is_empty() || hote.is_empty() || hote.starts_with('-') || hote.contains(char::is_whitespace) {
        return Err("nom et hôte SSH requis (ex. serveur1 ou utilisateur@192.168.1.20)".into());
    }
    let mut machines = lire_machines();
    if machines.iter().any(|m| m.nom == nom) || nom == "Ce Mac" {
        return Err(format!("« {nom} » existe déjà"));
    }
    let systeme = serveur_windows::systeme(&hote).await.filter(|s| *s == "windows").unwrap_or_default().to_owned();
    let m = Machine { nom, hote, port_api: 8700, fichier_jeton: jeton_defaut(), reveil: None, systeme };
    let ferme = etat.appel(&m, reqwest::Method::GET, "ferme", None).await?;
    machines.push(m);
    ecrire_machines(&machines)?;
    Ok(json!({"iphones": ferme.get("telephones").and_then(|t| t.as_array()).map_or(0, |t| t.len())}))
}

#[tauri::command]
async fn retirer_serveur(etat: tauri::State<'_, Etat>, nom: String) -> Result<(), String> {
    let machines: Vec<Machine> = lire_machines().into_iter().filter(|m| m.nom != nom).collect();
    ecrire_machines(&machines)?;
    etat.liaisons.lock().await.remove(&nom);
    Ok(())
}

/// Compte Apple : iPhones inscrits sur 100, ceux en traitement, certificats et profils.
#[tauri::command]
async fn apple() -> Result<Value, String> {
    let a = scx_apple::Apple::depuis_config().map_err(|e| format!("{e:#}"))?;
    let appareils = a.appareils().await.map_err(|e| format!("{e:#}"))?;
    let certificats = a.certificats().await.map_err(|e| format!("{e:#}"))?;
    let profils = a.profils().await.map_err(|e| format!("{e:#}"))?;
    Ok(json!({
        "inscrits": appareils.len(),
        "limite": scx_apple::LIMITE_IPHONES,
        "actifs": appareils.iter().filter(|x| x.etat == "ENABLED").count(),
        "autres": appareils.iter().filter(|x| x.etat != "ENABLED").collect::<Vec<_>>(),
        "appareils": appareils,
        "certificat_local": scx_apple::Apple::certificat_local(),
        "certificats": certificats,
        "profils": profils,
        "signature_scx": scx_apple::dossier_signature().join("cle.pem").exists(),
        "equipe": a.equipe().await.ok().flatten(),
    }))
}

/// Suppression chez Apple, à la demande de la personne (confirmée dans l'app) : profil, certificat, ou iPhone
/// désactivé / réactivé.
#[tauri::command]
async fn apple_modifier(action: String, id: String) -> Result<(), String> {
    let a = scx_apple::Apple::depuis_config().map_err(|e| format!("{e:#}"))?;
    match action.as_str() {
        "supprimer_profil" => a.supprimer_profil(&id).await,
        "revoquer_certificat" => a.revoquer_certificat(&id).await,
        "desactiver" => a.regler_appareil(&id, false).await,
        "activer" => a.regler_appareil(&id, true).await,
        _ => return Err("action inconnue".into()),
    }
    .map_err(|e| format!("{e:#}"))
}

/// Tunnels du direct laissés par une app arrêtée sans passer par sa sortie (kill, plantage) : rattachés à
/// launchd (parent 1), reconnus à leurs options. Fermés au démarrage (il y en avait des centaines).
#[cfg(windows)]
fn fermer_tunnels_orphelins() {
    // à part : PowerShell met une à deux secondes
    std::thread::spawn(|| {
        let _ = poste::cmd_sync("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "Get-CimInstance Win32_Process -Filter \"Name='ssh.exe'\" | Where-Object { $_.CommandLine -match 'ServerAliveCountMax=2' -and $_.CommandLine -match '-N -o ExitOnForwardFailure=yes -L ' -and -not (Get-Process -Id $_.ParentProcessId -ErrorAction SilentlyContinue) } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }"])
            .stdin(Stdio::null()).output();
    });
}
#[cfg(not(windows))]
fn fermer_tunnels_orphelins() {
    let Ok(o) = poste::cmd_sync("ps").args(["-ax", "-o", "pid=,ppid=,args="]).output() else { return };
    for l in String::from_utf8_lossy(&o.stdout).lines() {
        let mut it = l.split_whitespace();
        let (Some(pid), Some(ppid)) = (it.next(), it.next()) else { continue };
        let args: Vec<&str> = it.collect();
        let args = args.join(" ");
        if ppid == "1" && args.starts_with("ssh -o BatchMode=yes") && args.contains("-N -o ExitOnForwardFailure=yes -L ") {
            let _ = poste::cmd_sync("kill").arg(pid).status();
        }
    }
}

// L'écran de la fiche dans une vue web à part, posée sur la fiche. Dans une iframe, la page de la session
// partageait le fil de l'interface : chaque mise à jour de l'app (flotte, vignettes, compteurs) retardait ses
// images, et les grands écrans (iPhone 12 : 1136×2464 à 50 i/s) saccadaient, au ralenti. La même page dans une
// fenêtre à part est fluide (essayé) : la vue séparée a son propre fil.
const VUE_ECRAN: &str = "ecran";
static URL_ECRAN: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// rayon des coins appliqué à la vue (en points), -1 : pas encore
static COIN_ECRAN: std::sync::Mutex<f64> = std::sync::Mutex::new(-1.0);

/// visibilité appliquée à la vue (0 : pas encore)
static VISIBLE_ECRAN: std::sync::Mutex<u8> = std::sync::Mutex::new(0);

/// Vue en place mais transparente tant que sa première image n'est pas là (ou qu'un voile de la fiche doit se
/// voir) : elle est déjà peinte quand elle apparaît, sans l'écran noir d'une vue qui revient dans la fenêtre.
fn montrer_vue_ecran(v: &tauri::Webview, visible: bool) {
    #[cfg(target_os = "macos")]
    let _ = v.with_webview(move |p| unsafe {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        let vue = p.inner() as *mut AnyObject;
        if !vue.is_null() {
            let alpha: f64 = if visible { 1.0 } else { 0.0 };
            let _: () = msg_send![vue, setAlphaValue: alpha];
        }
    });
    #[cfg(not(target_os = "macos"))]
    let _ = (v, visible);
}

/// Coins de la vue arrondis comme la vitre de la fiche : la vue native est un rectangle, ses coins noirs
/// cachaient le liseré du téléphone (points noirs aux quatre angles).
fn arrondir_vue_ecran(v: &tauri::Webview, rayon: f64) {
    #[cfg(target_os = "macos")]
    let _ = v.with_webview(move |p| unsafe {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        let vue = p.inner() as *mut AnyObject;
        if vue.is_null() {
            return;
        }
        let _: () = msg_send![vue, setWantsLayer: true];
        let couche: *mut AnyObject = msg_send![vue, layer];
        if couche.is_null() {
            return;
        }
        let _: () = msg_send![couche, setCornerRadius: rayon];
        let _: () = msg_send![couche, setMasksToBounds: true];
    });
    #[cfg(not(target_os = "macos"))]
    let _ = (v, rayon);
}
/// Dans la vue séparée, `parent` n'existe plus : la page croit toujours parler à l'app par postMessage, ses
/// messages partent en événement Tauri (« scx_ecran »), et l'app lui répond par `__scx_recevoir`.
const PONT_ECRAN: &str = r#"(() => {
  if (window.top !== window) return;
  const pont = { postMessage: (m) => { try { window.__TAURI_INTERNALS__.invoke('plugin:event|emit', { event: 'scx_ecran', payload: m }); } catch (e) {} } };
  try { Object.defineProperty(window, 'parent', { get: () => pont, configurable: true }); } catch (e) {}
  // ⌘K : la recherche de l'app s'ouvre aussi quand c'est l'iPhone qui a le clavier
  document.addEventListener('keydown', (e) => {
    if (!(e.metaKey || e.ctrlKey) || e.shiftKey || e.altKey || e.key.toLowerCase() !== 'k') return;
    e.preventDefault(); e.stopImmediatePropagation();
    if (!e.repeat) pont.postMessage({ scx_palette: true });
  }, true);
  window.__scx_recevoir = (data) => {
    // coins de l'écran arrondis comme la vitre de la fiche (la vue native est un rectangle)
    if (data && typeof data.scx_coin === 'number') {
      let st = document.getElementById('scx-coin');
      if (!st) { st = document.createElement('style'); st.id = 'scx-coin'; (document.head || document.documentElement).appendChild(st); }
      st.textContent = 'html, body { background: #000 !important; }';
      return;
    }
    const ev = new MessageEvent('message', { data });
    try { Object.defineProperty(ev, 'source', { value: pont }); } catch (e) {}
    window.dispatchEvent(ev);
  };
})();"#;

/// Ouvre la vue de l'écran (ou la déplace, ou lui change de page) au rectangle donné, en points de la fenêtre.
#[tauri::command]
async fn ecran_placer(
    app: tauri::AppHandle,
    url: String,
    x: f64,
    y: f64,
    l: f64,
    h: f64,
    coin: Option<f64>,
    visible: Option<bool>,
) -> Result<(), String> {
    let voulu = if visible.unwrap_or(true) { 2u8 } else { 1u8 };
    use tauri::Manager;
    let u: tauri::Url = url.parse().map_err(|e| format!("adresse : {e}"))?;
    if !matches!(u.host_str(), Some("127.0.0.1" | "localhost")) {
        return Err("seules les sessions jointes par 127.0.0.1 s'ouvrent ici".into());
    }
    let position = tauri::LogicalPosition::new(x, y);
    let taille = tauri::LogicalSize::new(l.max(1.0), h.max(1.0));
    if let Some(v) = app.get_webview(VUE_ECRAN) {
        // la visibilité d'abord : la page de l'iPhone précédent ne doit pas se voir pendant le changement
        let changer = { let mut a = VISIBLE_ECRAN.lock().unwrap(); let c = *a != voulu; *a = voulu; c };
        if changer {
            montrer_vue_ecran(&v, voulu == 2);
        }
        let changer = { let mut a = URL_ECRAN.lock().unwrap(); let c = *a != url; if c { *a = url.clone(); } c };
        if changer {
            v.navigate(u).map_err(|e| e.to_string())?;
        }
        v.set_position(position).map_err(|e| e.to_string())?;
        v.set_size(taille).map_err(|e| e.to_string())?;
        if let Some(r) = coin {
            let changer = { let mut a = COIN_ECRAN.lock().unwrap(); let c = *a != r; *a = r; c };
            if changer {
                arrondir_vue_ecran(&v, r);
            }
        }
        return Ok(());
    }
    let fenetre = app.get_window("main").ok_or("fenêtre principale absente")?;
    let vue = tauri::webview::WebviewBuilder::new(VUE_ECRAN, tauri::WebviewUrl::External(u))
        .initialization_script(PONT_ECRAN)
        .background_color(tauri::window::Color(0, 0, 0, 255));
    let v = fenetre.add_child(vue, position, taille).map_err(|e| e.to_string())?;
    *URL_ECRAN.lock().unwrap() = url;
    let r = coin.unwrap_or(0.0);
    *COIN_ECRAN.lock().unwrap() = r;
    arrondir_vue_ecran(&v, r);
    *VISIBLE_ECRAN.lock().unwrap() = voulu;
    montrer_vue_ecran(&v, voulu == 2);
    Ok(())
}

/// Ferme la vue de l'écran (fiche quittée : le flux s'arrête avec elle).
#[tauri::command]
async fn ecran_fermer(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    URL_ECRAN.lock().unwrap().clear();
    *COIN_ECRAN.lock().unwrap() = -1.0;
    *VISIBLE_ECRAN.lock().unwrap() = 0;
    if let Some(v) = app.get_webview(VUE_ECRAN) {
        v.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Un message de l'app à la page de l'écran (comme postMessage vers l'iframe).
#[tauri::command]
async fn ecran_message(app: tauri::AppHandle, message: Value) -> Result<(), String> {
    use tauri::Manager;
    let v = app.get_webview(VUE_ECRAN).ok_or("pas de vue d'écran")?;
    v.eval(format!("window.__scx_recevoir && window.__scx_recevoir({message})")).map_err(|e| e.to_string())
}

/// Rend le clavier à l'app quand la vue de l'écran l'avait (⌘K tapé dans l'iPhone).
#[tauri::command]
async fn clavier_app(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    app.get_webview("main").ok_or("fenêtre principale absente")?.set_focus().map_err(|e| e.to_string())
}

fn main() {
    if poste::preparer() {
        return;
    }
    aide::ouvrir_journal();
    let _ = rustls::crypto::ring::default_provider().install_default();
    fermer_tunnels_orphelins();
    let app = tauri::Builder::default();
    #[cfg(windows)]
    let app = app.plugin(tauri_plugin_single_instance::init(|app, _, _| icone::montrer(app)));
    app.plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .manage(Etat::default())
        .setup(|app| {
            // une ferme déjà lancée (launchd) trouve l'image dès son prochain essai, sans redémarrer
            std::thread::spawn(poser_image_dev);
            demarrer_ferme_locale();
            // le site du Mac : cette app en version web, toutes les machines (téléphone, autre ordinateur)
            tauri::async_runtime::spawn(site_mac::servir(app.handle().clone()));
            // aide à distance : journaux envoyés au développeur, seulement si la personne l'a acceptée
            tauri::async_runtime::spawn(aide::tourner(app.handle().clone()));
            // SCX_VUE=apple|traiter|serveurs|tutoriels : ouvre l'app sur cette page (essais, liens).
            let vue = std::env::var("SCX_VUE").unwrap_or_default();
            let fenetre = tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::default())
                .title("ios-scrcpy")
                .inner_size(1200.0, 780.0)
                .min_inner_size(900.0, 560.0)
                .initialization_script(format!("window.SCX_VUE = {}; window.SCX_OS = \"{}\";", serde_json::to_string(&vue).unwrap(), std::env::consts::OS));
            #[cfg(target_os = "macos")]
            let fenetre = fenetre.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
            // barre de titre de Windows : sombre, comme l'app
            #[cfg(windows)]
            let fenetre = fenetre.theme(Some(tauri::Theme::Dark)).skip_taskbar(true);
            #[cfg(windows)]
            let fenetre = fenetre.visible(!std::env::args().any(|a| a == "--fond"));
            fenetre.build()?;
            #[cfg(windows)]
            {
                icone::poser(app.handle())?;
                // « --fond » : lancée à l'ouverture de session d'un PC serveur (installer/windows.ps1), pour son site
                if std::env::args().any(|a| a == "--fond") {
                    icone::ranger(app.handle());
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![conso::forfaits, conso::forfait_ajouter, conso::forfait_lire, conso::forfait_code, conso::forfait_relier, conso::forfait_retirer, arrivee, redemander_confiance, icones_lire, icones_ecrire, 
            flotte, geste, vignette, infos, serveurs, ajouter_serveur, retirer_serveur, apple, outils,
            configurer_apple, creer_certificat, definir_code, proxy_4g, tunnel, setup, setup_image, renommer, retirer_tel, signer_tel, signer_auto, wda_maj_auto, raccourci_creer, raccourci_icloud, wifi_ferme, wifi_proxy, mode_dev_auto, oublier_debranches, version_app, mettre_a_jour_serveur, mettre_a_jour_app, lien_web, apple_modifier, direct, video, video_tous, video_defaut, reglages_video, repos, relance_decharge, serveur_action, allumer_machine, configurer_reveil, passer_tailscale, installer_tailscale, tailscale_etat, installer_serveur, ferme_locale, ferme_locale_etat, installer_python, installer_pilote_apple, trace_ui, outil_tel, capture_tel, montrer_fichier, verifier_maj, aide::diagnostic_etat, aide::diagnostic_choisir, aide::journal_app,
            apple_id_etat, apple_id_connecter, apple_id_2fa, apple_id_deconnecter, apple_id_equipes, apple_id_choisir_equipe,
            apple_id_certificats, apple_id_creer_certificat, apple_id_appareils, apple_id_inscrire_et_profil,
            ecran_placer, ecran_fermer, ecran_message, clavier_app, menu_icone
        ])
        .build(tauri::generate_context!())
        .expect("scx-app n'a pas pu démarrer")
        .run(|app, ev| {
            use tauri::Manager;
            // Les tunnels SSH du direct s'arrêtent avec l'app (sinon ils restent ouverts pour rien).
            if let tauri::RunEvent::Exit = ev {
                aide::noter("app quittée");
                arreter_ferme_locale();
                if let Ok(mut d) = app.state::<Etat>().directs.try_lock() {
                    for (_, (_, ssh)) in d.iter_mut() {
                        let _ = ssh.start_kill();
                    }
                }
            }
        });
}

#[cfg(test)]
mod essais {
    /// Chaque `invoke("…")` de l'interface est une commande inscrite dans generate_handler (sinon « Command … not found »).
    #[test]
    fn commandes_de_l_interface_inscrites() {
        let source = include_str!("main.rs");
        let debut = source.find(concat!("generate_", "handler![")).expect("liste des commandes");
        let liste = &source[debut..debut + source[debut..].find(']').unwrap()];
        let inscrites: std::collections::HashSet<&str> = liste["generate_handler![".len()..].split(',').map(|x| x.trim().rsplit("::").next().unwrap_or_default()).filter(|x| !x.is_empty()).collect();
        let ui = include_str!("../ui/app.js");
        let mut manquantes = Vec::new();
        for morceau in ui.split("invoke(\"").skip(1) {
            let nom = &morceau[..morceau.find('"').unwrap()];
            if !inscrites.contains(nom) && !manquantes.contains(&nom) {
                manquantes.push(nom);
            }
        }
        assert!(manquantes.is_empty(), "commandes appelées par app.js mais pas inscrites : {manquantes:?}");
    }

    use super::*;

    /// Le système est demandé avant de ranger la clé ; un refus du mot de passe se dit clairement. Avec un faux ssh :
    /// PATH=DOSSIER_DU_FAUX:$PATH cargo test -p scx-app autoriser_par_mot_de_passe -- --ignored
    #[tokio::test]
    #[ignore = "demande un faux ssh dans le PATH"]
    async fn autoriser_par_mot_de_passe() {
        assert_eq!(autoriser_cle("moi@linux", "bon").await, Ok(()));
        assert_eq!(autoriser_cle("mon nom@windows", "bon").await, Ok(()));
        assert_eq!(autoriser_cle("moi@linux", "faux").await, Err("mot de passe ou utilisateur refusé".into()));
    }

    #[test]
    fn wda_ancien_jamais_par_dessus_le_nouveau() {
        let d = std::env::temp_dir().join(format!("scx-essai-wda-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (vieux, neuf, absent) = (d.join("vieux.ipa"), d.join("neuf.ipa"), d.join("absent.ipa"));
        for (f, age) in [(&vieux, 3600), (&neuf, 0)] {
            let f = std::fs::File::create(f).unwrap();
            f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(age)).unwrap();
        }
        assert!(!plus_recent(&vieux, &neuf));
        assert!(plus_recent(&neuf, &vieux));
        assert!(plus_recent(&vieux, &absent));
        assert!(!plus_recent(&absent, &neuf));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn version_publiee() {
        assert_eq!(version_de_page("/nunosint/ios-scrcpy/releases/tag/v2.1.55").as_deref(), Some("2.1.55"));
        assert_eq!(version_de_page("/nunosint/ios-scrcpy/releases"), None);
        assert_eq!(version_de_page("/login"), None);
        assert!(plus_recente("2.1.55", "2.1.54") && plus_recente("2.2.0", "2.1.99") && plus_recente("2.1.100", "2.1.99"));
        assert!(!plus_recente("2.1.54", "2.1.54") && !plus_recente("2.1.9", "2.1.54"));
    }

    #[test]
    fn maj_app_cible_et_somme() {
        assert_eq!(cible_maj_app(std::path::Path::new("/Applications/ios-scrcpy.app")), PathBuf::from("/Applications/ios-scrcpy.app"));
        assert_eq!(cible_maj_app(std::path::Path::new("/Users/a/Bureau/ios-scrcpy.app")), PathBuf::from("/Users/a/Bureau/ios-scrcpy.app"));
        // copie temporaire de macOS (app pas déplacée) : la nouvelle va dans /Applications
        assert_eq!(
            cible_maj_app(std::path::Path::new("/private/var/folders/lk/x/T/AppTranslocation/0751/d/ios-scrcpy.app")),
            PathBuf::from("/Applications/ios-scrcpy.app")
        );
        // lancée hors d'un .app (cargo run) : /Applications
        assert_eq!(cible_maj_app(std::path::Path::new("/Users/a/ios-scrcpy/rust/target")), PathBuf::from("/Applications/ios-scrcpy.app"));
        let sommes = "2A49D6  ios-scrcpy-mac.zip\nbe06c0  scx-linux-x86_64\n";
        assert_eq!(somme_attendue(sommes, "ios-scrcpy-mac.zip").as_deref(), Some("2a49d6"));
        assert_eq!(somme_attendue(sommes, "scx-linux-x86_64").as_deref(), Some("be06c0"));
        assert_eq!(somme_attendue(sommes, "autre"), None);
    }

    #[test]
    fn image_dev_posee_si_absente() {
        let d = std::env::temp_dir().join(format!("scx-ddi-{}", std::process::id()));
        let (livree, cible) = (d.join("livree"), d.join("cible"));
        std::fs::create_dir_all(&livree).unwrap();
        // rien de livré : rien posé
        assert!(!poser_image_dev_dans(&cible, Some(&livree)));
        for f in ["Image.dmg", "Image.trustcache", "BuildManifest.plist"] {
            std::fs::write(livree.join(f), f).unwrap();
        }
        assert!(poser_image_dev_dans(&cible, Some(&livree)));
        assert_eq!(std::fs::read_to_string(cible.join("Image.dmg")).unwrap(), "Image.dmg");
        // déjà là (celle de la machine, peut-être plus récente) : gardée telle quelle
        std::fs::write(cible.join("Image.dmg"), "la sienne").unwrap();
        assert!(poser_image_dev_dans(&cible, None));
        assert_eq!(std::fs::read_to_string(cible.join("Image.dmg")).unwrap(), "la sienne");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn machines_json_valeurs_par_defaut() {
        // ~/.config/scx/machines.json écrit par les versions précédentes : champs facultatifs complétés
        let m: Vec<Machine> = serde_json::from_value(json!([
            {"nom": "labo", "hote": "essai@192.0.2.10"},
            {"nom": "octo", "hote": "octo", "port_api": 8800, "fichier_jeton": "/srv/ferme/jeton"},
            {"nom": "local"},
        ]))
        .unwrap();
        assert_eq!((m[0].port_api, m[0].fichier_jeton.as_str()), (8700, "~/ios-ferme/jeton-chef"));
        assert_eq!((m[1].port_api, m[1].fichier_jeton.as_str()), (8800, "/srv/ferme/jeton"));
        assert_eq!(m[2].hote, "", "sans hôte : cette machine");
        let relu: Vec<Machine> = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
        assert_eq!(relu[1].fichier_jeton, "/srv/ferme/jeton");
    }

    /// Les erreurs montrées dans l'app ne contiennent jamais l'adresse (elle porte le jeton de la ferme).
    #[tokio::test]
    #[allow(deprecated)] // même fournisseur que l'app (default_provider)
    async fn erreurs_reseau_sans_jeton() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::new();
        // port 1 de cette machine : refusé tout de suite, rien ne sort
        let e = client.get("http://127.0.0.1:1/api/ferme?jeton=SECRET123").send().await.unwrap_err();
        let texte = erreur_propre(e);
        assert!(texte.starts_with("La ferme ne répond pas"), "{texte}");
        let e = client.get("http://127.0.0.1:1/api/ferme?jeton=SECRET123").timeout(Duration::ZERO).send().await.unwrap_err();
        assert!(!erreur_propre(e).contains("SECRET123"));
        let e = client.get("http://exa mple.invalid/?jeton=SECRET123").send().await.unwrap_err();
        assert!(!erreur_propre(e).contains("SECRET123"), "adresse invalide : sans l'adresse");
    }
}

/// Met un texte entre apostrophes pour le shell (les apostrophes internes échappées).
fn shell_quote(t: &str) -> String {
    format!("'{}'", t.replace('\'', "'\\''"))
}

/// Image développeur livrée avec l'app, posée là où la ferme la lit (~/.local/share/scx/ddi) quand elle y manque :
/// un Mac sans Xcode n'en a pas, et sans elle aucun iPhone ne démarre (ni doigt, ni WDA, ni vidéo CoreDevice).
fn poser_image_dev() {
    poser_image_dev_dans(&maison().join(".local/share/scx/ddi"), poste::ressources().map(|r| r.join("ddi")).as_deref());
}
fn poser_image_dev_dans(dossier: &std::path::Path, livree: Option<&std::path::Path>) -> bool {
    const FICHIERS: [&str; 3] = ["Image.dmg", "Image.trustcache", "BuildManifest.plist"];
    let present = |d: &std::path::Path| FICHIERS.iter().all(|f| d.join(f).metadata().map(|m| m.len() > 0).unwrap_or(false));
    if present(dossier) {
        return true;
    }
    let Some(livree) = livree.filter(|l| present(l)) else { return false };
    if std::fs::create_dir_all(dossier).is_err() {
        return false;
    }
    // copie à côté puis renommage : jamais un fichier à moitié écrit lu par la ferme
    FICHIERS.iter().all(|f| {
        let tmp = dossier.join(format!(".{f}.copie"));
        std::fs::copy(livree.join(f), &tmp).is_ok() && std::fs::rename(&tmp, dossier.join(f)).is_ok()
    })
}
