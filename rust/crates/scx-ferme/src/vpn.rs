//! Tunnel d'un iPhone, tenu par la ferme : « tunnel » sur sa ligne de ferme.json (proxy et jeton). Tout le trafic de
//! l'iPhone sort par ce proxy ; en panne, refusé ou absent, plus rien ne sort (crates/scx-tunnel, wda/tunnel).
//!
//! Changer de proxy ne demande rien à l'iPhone (port de l'extension, par le câble). Seule la première pose l'ouvre :
//! installation, puis autorisation d'iOS touchée et code tapé comme le ferait une main (setup).

use super::*;
use anyhow::bail;
use scx_device::vpn::{VERSION, proxy_valide};

const RONDE: Duration = Duration::from_secs(60);
/// Pose toute seule ratée : on ne rouvre pas l'iPhone sans arrêt
const REPRISE: Duration = Duration::from_secs(20 * 60);
const ESSAIS: u8 = 3;

#[derive(Default)]
pub(crate) struct Suivi {
    /// {"proxy": {...}, "jeton": "..."} ; Null : pas de tunnel
    conf: Value,
    /// Pose ou retrait en cours : ce qui se passe, pour l'app
    en_cours: Option<&'static str>,
    /// Dernière réponse de l'extension, et quand
    etat: Option<(Value, Instant)>,
    erreur: String,
    /// Poses lancées toutes seules pour ce réglage, et la dernière
    seules: (u8, Option<Instant>),
}

impl Suivi {
    /// Pour l'app : ni mot de passe, ni jeton.
    fn resume(&self) -> Value {
        if self.conf.is_null() && self.en_cours.is_none() && self.erreur.is_empty() {
            return Value::Null;
        }
        let p = &self.conf["proxy"];
        let frais = self.etat.as_ref().filter(|(_, t)| t.elapsed() < RONDE * 5 / 2).map(|(e, _)| e);
        let vu = |c: &str| frais.map_or(Value::Null, |e| e[c].clone());
        json!({
            "hote": p["hote"], "port": p["port"], "utilisateur": p["utilisateur"],
            "en_cours": self.en_cours, "erreur": self.erreur,
            // faux : proxy voulu, mais l'iPhone (débranché ?) ne l'a pas encore reçu et garde l'ancien
            "pose": self.conf["pose"] == true,
            // le tunnel répond-il, et par quelle adresse sort-il vraiment ? pas ce qu'affiche iOS
            "actif": frais.is_some(), "ip": vu("ip"), "ip_vue": vu("ip_vue"), "souci": vu("souci"),
            "envoyes": vu("envoyes"), "recus": vu("recus"), "udp_refuses": vu("udp_refuses"),
            "maj": frais.is_some_and(|e| e["version"] != VERSION),
        })
    }
}

impl Telephone {
    pub(crate) fn tunnel_resume(&self) -> Value {
        self.vpn.lock().unwrap().resume()
    }

    pub(crate) fn a_un_tunnel(&self) -> bool {
        !self.vpn.lock().unwrap().conf.is_null()
    }

    pub(crate) fn reprendre_tunnel(&self) {
        self.vpn.lock().unwrap().conf = self.config["tunnel"].clone();
    }

    async fn usb_tunnel(&self) -> Result<scx_device::Iphone> {
        let i = tokio::time::timeout(Duration::from_secs(8), scx_device::trouver(&self.udid)).await.map_err(|_| anyhow!("liste USB sans réponse"))??;
        i.ok_or_else(|| anyhow!("l'iPhone n'est ni sur l'USB, ni joignable par le Wi-Fi"))
    }

    /// None : pas su
    async fn wifi_lu(&self) -> Option<bool> {
        let i = self.usb_tunnel().await.ok()?;
        tokio::time::timeout(Duration::from_secs(8), i.sur_wifi()).await.ok().flatten()
    }

    async fn en_wifi(&self) -> bool {
        self.wifi_lu().await == Some(true)
    }

    fn dire_tunnel(&self, quoi: &'static str) {
        self.vpn.lock().unwrap().en_cours = Some(quoi);
    }

    async fn commander(&self, commande: &str, proxy: Option<&Value>) -> Result<Value> {
        let jeton = self.vpn.lock().unwrap().conf["jeton"].as_str().unwrap_or_default().to_owned();
        let r = self.usb_tunnel().await?.commander_tunnel(&jeton, commande, proxy).await?;
        self.vpn.lock().unwrap().etat = Some((r.clone(), Instant::now()));
        Ok(r)
    }
}

/// L'app du tunnel livrée avec cette version.
fn livree() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok().and_then(|e| std::fs::canonicalize(e).ok())?;
    let d = exe.parent()?;
    let f = if cfg!(target_os = "macos") { d.parent()?.join("Resources/tunnel.ipa") } else { d.join("Resources/tunnel.ipa") };
    f.is_file().then_some(f)
}

/// L'app du tunnel signée pour cet iPhone. Refaite si l'app livrée a changé ou si le profil ne le couvre pas.
async fn ipa_signee(chef: &Chef, cle: &str) -> Result<PathBuf> {
    let source = livree().context("l'app du tunnel n'est pas livrée avec cette version")?;
    let _verrou = chef.verrou_signature.lock().await;
    let dossier = scx_apple::dossier_signature();
    let (ipa, marque) = (dossier.join("tunnel.ipa"), dossier.join("tunnel-livre.sha256"));
    let somme = crate::livree::sha256(&source)?;
    let dans_un_mois = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() as i64 + 30 * 86400;
    let couvert = scx_signature::infos_profil_ipa(&ipa)
        .is_ok_and(|p| p.iphones.iter().any(|u| cle_de(u) == cle) && p.expire.is_none_or(|e| e > dans_un_mois));
    if couvert && std::fs::read_to_string(&marque).is_ok_and(|m| m == somme) {
        return Ok(ipa);
    }
    if !couvert {
        scx_apple::Apple::depuis_config().context("il faut le compte Apple développeur")?.refaire_profils_tunnel().await?;
    }
    let sortie = ipa.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let neuf = sortie.with_extension("ipa.nouveau");
        scx_signature::signer_tunnel(&source, &neuf, &dossier)?;
        std::fs::rename(&neuf, &sortie)?;
        Ok(())
    })
    .await??;
    if !scx_signature::infos_profil_ipa(&ipa)?.iphones.iter().any(|u| cle_de(u) == cle) {
        bail!("Apple n'a pas encore activé cet iPhone : réessaie plus tard");
    }
    std::fs::write(marque, somme)?;
    Ok(ipa)
}

impl Chef {
    /// Écrit (ou retire) `champ` sur la ligne de cet iPhone dans ferme.json.
    pub(crate) async fn ecrire_ligne(&self, t: &Telephone, champ: &str, valeur: Option<Value>) -> Result<()> {
        let _verrou = self.verrou_config.lock().await;
        let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
        let ligne = config
            .get_mut("telephones")
            .and_then(|l| l.as_array_mut())
            .and_then(|l| l.iter_mut().find(|l| l.get("udid").and_then(|u| u.as_str()).map(cle_de) == Some(t.cle.clone())))
            .and_then(|l| l.as_object_mut())
            .ok_or_else(|| anyhow!("absent de ferme.json"))?;
        match valeur {
            Some(v) => ligne.insert(champ.into(), v),
            None => ligne.remove(champ),
        };
        let provisoire = self.reglages.config.with_extension("json.nouveau");
        std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
        std::fs::rename(&provisoire, &self.reglages.config)?;
        Ok(())
    }

    /// POST /api/tunnel : {"tel", "proxy": {"hote", "port", "utilisateur", "mdp"}} pose ou change le proxy (mot de passe
    /// absent : celui déjà gardé pour ce proxy) ; {"tel", "verifier": true} relit l'adresse IP de sortie ;
    /// {"tel", "maj": true} remplace l'app du tunnel par celle de cette version (l'iPhone sort quelques secondes sans
    /// proxy) ; {"tel", "retirer": true} enlève le tunnel. Rend l'état, sans mot de passe. La pose continue après la réponse.
    pub(crate) async fn tunnel(self: &Arc<Self>, t: &Arc<Telephone>, corps: &Value) -> Result<Value> {
        let rendre = || Ok(json!({"tunnel": t.tunnel_resume()}));
        if corps["verifier"] == true {
            if !t.a_un_tunnel() {
                bail!("pas de tunnel sur cet iPhone");
            }
            let r = t.commander("verifier", None).await?;
            t.vpn.lock().unwrap().erreur = r["erreur"].as_str().unwrap_or_default().to_owned();
            return rendre();
        }
        let (retirer, maj) = (corps["retirer"] == true, corps["maj"] == true);
        if !retirer && !maj && corps.get("proxy").is_none() {
            return rendre();
        }
        let conf = if retirer {
            Value::Null
        } else if maj {
            if !t.a_un_tunnel() {
                bail!("pas de tunnel sur cet iPhone");
            }
            t.vpn.lock().unwrap().conf.clone()
        } else {
            let mut p = corps["proxy"].clone();
            // null compris : sans proxy, l'iPhone ressortirait en direct, il faut le demander en clair
            proxy_valide(&p).map_err(|e| anyhow!("{e}"))?;
            if t.proxy_resume().is_object() {
                bail!("ferme d'abord le proxy 4G de cet iPhone : il sort exprès par sa puce");
            }
            let garde = t.vpn.lock().unwrap().conf.clone();
            if p.get("mdp").is_none() && ["hote", "utilisateur"].iter().all(|c| garde["proxy"][c] == p[c]) {
                p["mdp"] = garde["proxy"]["mdp"].clone();
            }
            let jeton = garde["jeton"].as_str().map_or_else(jeton_aleatoire, str::to_owned);
            json!({"proxy": p, "jeton": jeton})
        };
        {
            let mut s = t.vpn.lock().unwrap();
            if s.en_cours.is_some() {
                bail!("un réglage du tunnel est déjà en cours sur cet iPhone");
            }
            s.en_cours = Some("démarre");
            s.erreur.clear();
        }
        t.vpn.lock().unwrap().seules = (0, None);
        let (chef, tel) = (self.clone(), t.clone());
        let travail = tokio::spawn(async move { chef.travailler(&tel, conf, retirer, maj).await });
        // un simple changement de proxy est fini bien avant ; une première pose se suit dans l'état
        let _ = tokio::time::timeout(Duration::from_secs(8), travail).await;
        rendre()
    }

    /// Fait le réglage (« en_cours » déjà posé par l'appelant), puis en note l'issue.
    async fn travailler(self: &Arc<Self>, tel: &Arc<Telephone>, conf: Value, retirer: bool, maj: bool) {
        let r = if retirer { self.enlever_tunnel(tel).await } else { self.poser_tunnel(tel, conf, maj).await };
        let mut s = tel.vpn.lock().unwrap();
        s.en_cours = None;
        let (cause, suite) = match &r {
            Ok(()) if retirer => ("tunnel retiré".to_owned(), "l'iPhone sort par son propre réseau"),
            Ok(()) => (format!("tunnel posé, sort par {}", s.etat.as_ref().and_then(|(e, _)| e["ip"].as_str()).unwrap_or("une adresse pas encore vue")), ""),
            Err(e) => {
                s.erreur = format!("{e:#}");
                (format!("tunnel : {e:#}"), "")
            }
        };
        drop(s);
        self.noter(&tel.nom(), &cause, suite);
    }

    /// Pourquoi le proxy enregistré n'est pas encore posé tout seul sur cet iPhone. None : c'est le moment.
    async fn pas_encore(&self, t: &Telephone) -> Option<&'static str> {
        let (pret, regarde) = {
            let e = t.etat.lock().unwrap();
            (e.etat == "prêt", e.regardee)
        };
        if self.branche(&t.cle) != Some(true) || !pret {
            Some("l'iPhone n'est pas prêt")
        } else if regarde {
            Some("quelqu'un regarde l'iPhone")
        } else if !self.sur_usb(&t.cle) {
            Some("l'iPhone n'est pas branché")
        } else if t.wifi_lu().await == Some(false) {
            Some("l'iPhone n'est pas en Wi-Fi")
        } else {
            None
        }
    }

    async fn garder_tunnel(&self, t: &Telephone, conf: &Value, pose: bool) -> Result<()> {
        let mut conf = conf.clone();
        conf["pose"] = json!(pose);
        self.ecrire_ligne(t, "tunnel", Some(conf.clone())).await?;
        t.vpn.lock().unwrap().conf = conf;
        Ok(())
    }

    async fn poser_tunnel(self: &Arc<Self>, t: &Arc<Telephone>, conf: Value, maj: bool) -> Result<()> {
        // gardé d'abord : si la suite échoue, l'app montre ce qui était voulu
        self.garder_tunnel(t, &conf, false).await?;
        if self.branche(&t.cle) == Some(false) {
            bail!("proxy enregistré : il sera posé tout seul quand l'iPhone sera rebranché");
        }
        if maj || t.commander("proxy", Some(&conf["proxy"])).await.is_err() {
            // en 4G, le tunnel est arrêté exprès : rouvrir l'iPhone n'y changerait rien
            if t.wifi_lu().await == Some(false) {
                bail!("proxy enregistré : il sera posé tout seul quand l'iPhone sera en Wi-Fi");
            }
            self.installer_et_autoriser(t, &conf).await?;
        }
        self.garder_tunnel(t, &conf, true).await?;
        t.dire_tunnel("vérifie l'adresse IP");
        let r = t.commander("verifier", None).await?;
        match r["erreur"].as_str() {
            Some(e) => bail!("rien ne sort de l'iPhone : {e}"),
            None => Ok(()),
        }
    }

    async fn installer_et_autoriser(self: &Arc<Self>, t: &Arc<Telephone>, conf: &Value) -> Result<()> {
        t.dire_tunnel("prépare l'app du tunnel");
        let ipa = ipa_signee(self, &t.cle).await?;
        let i = t.usb_tunnel().await?;
        let jeton = conf["jeton"].as_str().unwrap_or_default();
        // un seul iPhone ouvert à la fois (Apple Pay)
        t.dire_tunnel("attend son tour");
        let _seul = self.verrou_tunnel.lock().await;
        let version = i.version_tunnel().await?;
        if version.as_deref() != Some(VERSION) {
            if version.is_some() {
                t.dire_tunnel("retire l'ancienne version");
                crate::setup::regler_tunnel(self, t, "", None, None).await?;
            }
            t.dire_tunnel("installe l'app du tunnel");
        } else {
            // déjà autorisé, juste arrêté : il remonte sans ouvrir l'iPhone
            let autorise = i.etape_tunnel().await.ok().flatten().is_some_and(|(e, _)| e == "pose");
            if autorise && i.relancer_tunnel(jeton).await.is_ok() && t.commander("proxy", Some(&conf["proxy"])).await.is_ok() {
                return Ok(());
            }
            t.dire_tunnel("demande l'autorisation à l'iPhone");
        }
        let ipa = (version.as_deref() != Some(VERSION)).then_some(ipa.as_path());
        crate::setup::regler_tunnel(self, t, jeton, Some(&conf["proxy"]), ipa).await?;
        t.dire_tunnel("attend le tunnel");
        let fin = Instant::now() + Duration::from_secs(25);
        loop {
            match t.commander("etat", None).await {
                Ok(_) => return Ok(()),
                Err(e) if Instant::now() > fin => {
                    let etape = i.etape_tunnel().await.ok().flatten().map(|(e, x)| format!(" ({e} {x})")).unwrap_or_default();
                    return Err(e.context(format!("le tunnel n'a pas démarré{etape}")));
                }
                Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        }
    }

    async fn enlever_tunnel(self: &Arc<Self>, t: &Arc<Telephone>) -> Result<()> {
        if t.usb_tunnel().await?.version_tunnel().await?.is_some() {
            t.dire_tunnel("retire le tunnel");
            let _seul = self.verrou_tunnel.lock().await;
            crate::setup::regler_tunnel(self, t, "", None, None).await?;
        }
        self.ecrire_ligne(t, "tunnel", None).await?;
        let mut s = t.vpn.lock().unwrap();
        (s.conf, s.etat) = (Value::Null, None);
        Ok(())
    }
}

/// Ce que la ferme peut dire du proxy d'un iPhone joint par le Wi-Fi seul.
fn sans_cable(pose: bool) -> &'static str {
    if pose {
        "état du proxy illisible sans câble : rebranche l'iPhone pour le vérifier"
    } else {
        "proxy pas encore posé sur l'iPhone : rebranche-le pour qu'il le reçoive"
    }
}

/// Relit chaque minute les tunnels en place.
pub(crate) async fn boucle(chef: Arc<Chef>) {
    let mut poses: Option<tokio::task::JoinHandle<()>> = None;
    while !chef.arrete() {
        let tels: Vec<_> = chef.telephones.lock().unwrap().clone();
        let mut a_poser: Vec<Arc<Telephone>> = Vec::new();
        for t in tels.iter().filter(|t| t.a_un_tunnel() && chef.branche(&t.cle) == Some(true) && t.vpn.lock().unwrap().en_cours.is_none()) {
            // sans câble, iOS ferme le port de l'extension : son silence ne dit pas que le tunnel est arrêté, et le relancer
            // à chaque tour ne le ferait pas parler
            if t.en_wifi_seul() {
                let mut s = t.vpn.lock().unwrap();
                s.erreur = sans_cable(s.conf["pose"] == true).into();
                continue;
            }
            // proxy changé pendant que l'iPhone était débranché : il le reçoit maintenant
            let conf = t.vpn.lock().unwrap().conf.clone();
            if conf["pose"] != true {
                let r = match t.commander("proxy", Some(&conf["proxy"])).await {
                    Ok(_) => chef.garder_tunnel(t, &conf, true).await,
                    Err(e) => Err(e),
                };
                if let Err(e) = r {
                    let attente = chef.pas_encore(t).await;
                    let mut s = t.vpn.lock().unwrap();
                    let (n, dernier) = s.seules;
                    match attente {
                        None if n < ESSAIS && dernier.is_none_or(|d| d.elapsed() > REPRISE) => a_poser.push(t.clone()),
                        None if n > 0 => {} // l'erreur de la dernière pose reste affichée
                        x => s.erreur = format!("proxy pas encore posé sur l'iPhone : {}", x.map_or_else(|| format!("{e:#}"), str::to_owned)),
                    }
                    continue;
                }
                t.vpn.lock().unwrap().etat = None;
            }
            // l'adresse n'est redemandée que si elle manque (proxy changé, réseau revenu)
            let sans_ip = t.vpn.lock().unwrap().etat.as_ref().is_none_or(|(e, _)| e["ip"].is_null());
            let r = t.commander(if sans_ip { "verifier" } else { "etat" }, None).await;
            // arrêté alors que l'iPhone est en Wi-Fi : on le remonte. En 4G, il doit rester arrêté.
            let r = match r {
                Err(e) if t.en_wifi().await => {
                    let jeton = t.vpn.lock().unwrap().conf["jeton"].as_str().unwrap_or_default().to_owned();
                    match t.usb_tunnel().await {
                        Ok(i) => i.relancer_tunnel(&jeton).await.map(|()| Value::Null),
                        Err(_) => Err(e),
                    }
                }
                r => r,
            };
            let mut s = t.vpn.lock().unwrap();
            match r {
                Ok(_) => s.erreur.clear(),
                // le tunnel ne tourne qu'en Wi-Fi : arrêté n'est pas forcément une panne
                Err(_) => s.erreur = "tunnel arrêté : l'iPhone n'est pas en Wi-Fi, ou son VPN a été coupé dans Réglages".into(),
            }
        }
        // iPhones revenus avec un proxy enregistré : posés l'un après l'autre, sans arrêter la ronde
        if !a_poser.is_empty() && poses.as_ref().is_none_or(|p| p.is_finished()) {
            let chef = chef.clone();
            poses = Some(tokio::spawn(async move {
                for t in a_poser {
                    if chef.arrete() || chef.pas_encore(&t).await.is_some() {
                        continue;
                    }
                    let conf = {
                        let mut s = t.vpn.lock().unwrap();
                        if s.en_cours.is_some() || s.conf.is_null() || s.conf["pose"] == true {
                            continue;
                        }
                        s.en_cours = Some("démarre");
                        s.erreur.clear();
                        s.seules = (s.seules.0 + 1, Some(Instant::now()));
                        s.conf.clone()
                    };
                    chef.travailler(&t, conf, false, false).await;
                }
            }));
        }
        tokio::time::sleep(RONDE).await;
    }
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn resume_sans_secret() {
        assert_eq!(Suivi::default().resume(), Value::Null);
        let mut s = Suivi { conf: json!({"proxy": {"hote": "h", "port": 1, "utilisateur": "u", "mdp": "tres-secret"}, "jeton": "jeton-secret"}), ..Default::default() };
        let r = s.resume();
        assert!(!r.to_string().contains("secret"), "{r}");
        assert_eq!((&r["hote"], &r["actif"], &r["ip"]), (&json!("h"), &json!(false), &Value::Null));
        s.etat = Some((json!({"ip": "203.0.113.1", "recus": 5}), Instant::now()));
        assert_eq!((s.resume()["actif"].clone(), s.resume()["ip"].clone()), (json!(true), json!("203.0.113.1")));
        s.etat = Some((json!({"ip": "203.0.113.1"}), Instant::now().checked_sub(RONDE * 3).unwrap()));
        assert_eq!((s.resume()["actif"].clone(), s.resume()["ip"].clone()), (json!(false), Value::Null), "réponse trop vieille : plus « actif »");
    }
}
