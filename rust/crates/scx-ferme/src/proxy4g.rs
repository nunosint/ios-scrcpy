//! Proxy 4G d'un iPhone, tenu par la ferme : « proxy_4g » sur sa ligne de ferme.json (port, utilisateur, mdp). Il ne
//! dépend ni de WDA ni de la session : fermée, l'app de l'iPhone est rouverte en arrière-plan (scx-device, mandataire).
//! Ouvert sur cette machine et sur son adresse Tailscale, jamais sur le réseau local ; toujours avec un mot de passe.

use super::*;
use scx_device::mandataire::{Acces, Compteurs, Relais, servir};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};

/// Port du proxy : celui de la session plus 2000 (8720 → 10720 ; plus 1000, c'est l'adresse https)
const ECART_PORT: u16 = 2000;

pub(crate) struct Proxy {
    port: u16,
    acces: Acces,
    relais: Arc<Relais>,
    compteurs: Arc<Compteurs>,
    souci: Arc<Mutex<String>>,
    /// Adresse vue de l'extérieur à la dernière vérification
    ip: Mutex<Option<String>>,
    taches: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.taches.iter().for_each(|t| t.abort());
    }
}

/// Adresse Tailscale de cette machine (100.64.0.0/10) : celle que le système prendrait pour joindre Tailscale.
/// Rien n'est envoyé.
fn adresse_tailscale() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((Ipv4Addr::new(100, 100, 100, 100), 53)).ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(a) if a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64 => Some(a),
        _ => None,
    }
}

impl Proxy {
    fn ouvrir(udid: &str, conf: &Value) -> Option<Arc<Proxy>> {
        let port = u16::try_from(conf["port"].as_u64()?).ok()?;
        let acces = Acces { utilisateur: conf["utilisateur"].as_str()?.into(), mdp: conf["mdp"].as_str().filter(|m| !m.is_empty())?.into() };
        let relais = Arc::new(Relais::nouveau(udid));
        let compteurs = Arc::new(Compteurs::default());
        let souci = Arc::new(Mutex::new(String::new()));
        // l'adresse Tailscale peut arriver après la ferme (démarrage de la machine) : réessayée
        let taches = [false, true]
            .map(|tailscale| {
                let (acces, relais, compteurs, souci) = (acces.clone(), relais.clone(), compteurs.clone(), souci.clone());
                tokio::spawn(async move {
                    loop {
                        let adresse = if tailscale { adresse_tailscale() } else { Some(Ipv4Addr::LOCALHOST) };
                        if let Some(a) = adresse {
                            match tokio::net::TcpListener::bind((a, port)).await {
                                Ok(e) => {
                                    souci.lock().unwrap().clear();
                                    return servir(e, relais, Some(acces), compteurs).await;
                                }
                                Err(e) => *souci.lock().unwrap() = format!("port {port} : {e}"),
                            }
                        }
                        tokio::time::sleep(Duration::from_secs(10)).await;
                    }
                })
            })
            .into();
        Some(Arc::new(Proxy { port, acces, relais, compteurs, souci, ip: Mutex::new(None), taches }))
    }

    /// Ce que l'API en montre à chaque lecture : jamais le mot de passe.
    fn resume(&self) -> Value {
        let c = &self.compteurs;
        let lire = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
        let souci = self.souci.lock().unwrap().clone();
        json!({
            "port": self.port, "envoyes": lire(&c.envoyes), "recus": lire(&c.recus), "ouvertes": lire(&c.ouvertes), "total": lire(&c.total),
            "erreur": if souci.is_empty() { c.erreur.lock().unwrap().clone() } else { souci },
            "ip": *self.ip.lock().unwrap(),
        })
    }
}

impl Telephone {
    pub(crate) fn proxy_resume(&self) -> Value {
        self.proxy.lock().unwrap().as_ref().map_or(Value::Null, |p| p.resume())
    }

    /// Au démarrage de la ferme : le proxy gardé dans ferme.json.
    pub(crate) fn reprendre_proxy(&self) {
        let p = Proxy::ouvrir(&self.udid, &self.config["proxy_4g"]);
        *self.proxy.lock().unwrap() = p;
    }
}

impl Chef {
    /// POST /api/proxy_4g : {"tel", "actif": true/false} l'ouvre ou le ferme ; {"tel", "verifier": true} lit son adresse
    /// IP vue de l'extérieur ; dans tous les cas, rend de quoi s'y connecter.
    pub(crate) async fn proxy_4g(&self, t: &Telephone, corps: &Value) -> Result<Value> {
        if let Some(actif) = corps["actif"].as_bool()
            && actif != t.proxy.lock().unwrap().is_some()
        {
            let _verrou = self.verrou_config.lock().await;
            let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
            let ligne = config
                .get_mut("telephones")
                .and_then(|l| l.as_array_mut())
                .and_then(|l| l.iter_mut().find(|l| l.get("udid").and_then(|u| u.as_str()).map(cle_de) == Some(t.cle.clone())))
                .and_then(|l| l.as_object_mut())
                .ok_or_else(|| anyhow!("absent de ferme.json"))?;
            let conf = if actif {
                let port = t.port_voulu.checked_add(ECART_PORT).context("port")?;
                json!({"port": port, "utilisateur": "iphone", "mdp": jeton_aleatoire()})
            } else {
                Value::Null
            };
            if actif { ligne.insert("proxy_4g".into(), conf.clone()) } else { ligne.remove("proxy_4g") };
            let provisoire = self.reglages.config.with_extension("json.nouveau");
            std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
            std::fs::rename(&provisoire, &self.reglages.config)?;
            let neuf = Proxy::ouvrir(&t.udid, &conf);
            *t.proxy.lock().unwrap() = neuf;
            self.noter(&t.nom(), if actif { "proxy 4G ouvert" } else { "proxy 4G fermé" }, "");
        }
        let Some(p) = t.proxy.lock().unwrap().clone() else { return Ok(json!({"proxy_4g": null})) };
        if corps["verifier"].as_bool() == Some(true) {
            let ip = p.relais.ip_sortie().await;
            *p.ip.lock().unwrap() = ip.as_ref().ok().cloned();
            match ip {
                Ok(_) => p.compteurs.erreur.lock().unwrap().clear(),
                Err(e) => return Err(e),
            }
        }
        let mut r = p.resume();
        r["hote"] = if adresse_tailscale().is_some() { json!(self.hote_public) } else { json!("127.0.0.1") };
        r["utilisateur"] = json!(p.acces.utilisateur);
        r["mdp"] = json!(p.acces.mdp);
        Ok(json!({"proxy_4g": r}))
    }
}
