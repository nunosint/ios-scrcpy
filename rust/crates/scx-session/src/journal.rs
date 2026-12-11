//! Journal en direct de l'iPhone (os_trace_relay : le flux de `log stream`, avec processus, sous-système et niveau).
//! Lu seulement quand quelqu'un regarde : la première demande ouvre le flux, il se ferme seul 45 s après la dernière.
//! Les lignes restent en mémoire (les 6 000 dernières), numérotées : l'app demande « ce qui suit le n° N ».
//! iOS masque lui-même le contenu privé des messages (« <private> ») : ce qui passe est ce qu'iOS veut bien journaliser.

use anyhow::Result;
use idevice::IdeviceService;
use idevice::os_trace_relay::{LogLevel, OsTraceRelayClient};
use idevice::provider::IdeviceProvider;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const GARDE: usize = 6_000;
const SANS_LECTEUR: Duration = Duration::from_secs(45);

struct Etat {
    lignes: VecDeque<Value>,
    suivant: u64,
    demande: Instant,
    actif: bool,
    erreur: Option<String>,
}

static JOURNAL: Mutex<Option<Etat>> = Mutex::new(None);

fn niveau(l: LogLevel) -> &'static str {
    match l {
        LogLevel::Notice => "notice",
        LogLevel::Info => "info",
        LogLevel::Debug => "debug",
        LogLevel::Error => "erreur",
        LogLevel::Fault => "faute",
    }
}

/// Nom court d'un processus (/usr/libexec/locationd → locationd)
fn court(chemin: &str) -> &str {
    chemin.rsplit('/').next().unwrap_or(chemin)
}

async fn lire(provider: Arc<dyn IdeviceProvider>) {
    let fin = |e: String| {
        if let Some(j) = JOURNAL.lock().unwrap().as_mut() {
            j.actif = false;
            j.erreur = Some(e);
        }
    };
    let flux = match OsTraceRelayClient::connect(&*provider).await {
        Ok(c) => c.start_trace(None).await,
        Err(e) => Err(e),
    };
    let mut flux = match flux {
        Ok(f) => f,
        Err(e) => return fin(format!("journal de l'iPhone indisponible : {e}")),
    };
    loop {
        // personne ne regarde plus : on ferme
        if JOURNAL.lock().unwrap().as_ref().is_none_or(|j| j.demande.elapsed() > SANS_LECTEUR) {
            break;
        }
        let l = match tokio::time::timeout(Duration::from_secs(5), flux.next()).await {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => return fin(format!("journal coupé : {e}")),
            Err(_) => continue, // iPhone silencieux : on revérifie qu'on est encore regardé
        };
        let mut g = JOURNAL.lock().unwrap();
        let Some(j) = g.as_mut() else { break };
        let n = j.suivant;
        j.suivant += 1;
        let (sous, cat) = l.label.as_ref().map(|x| (x.subsystem.as_str(), x.category.as_str())).unwrap_or(("", ""));
        j.lignes.push_back(json!([
            n,
            l.timestamp.format("%H:%M:%S%.3f").to_string(),
            niveau(l.level),
            court(&l.filename),
            l.pid,
            sous,
            cat,
            l.message,
            court(&l.image_name),
        ]));
        while j.lignes.len() > GARDE {
            j.lignes.pop_front();
        }
    }
    if let Some(j) = JOURNAL.lock().unwrap().as_mut() {
        j.actif = false;
    }
}

/// Les lignes après `depuis` (au plus `max`), et ouvre le flux s'il est fermé.
/// Ligne : [n°, heure, niveau, processus, pid, sous-système, catégorie, message, image]
pub fn lignes(provider: &Arc<dyn IdeviceProvider>, depuis: u64, max: usize) -> Value {
    let mut g = JOURNAL.lock().unwrap();
    let j = g.get_or_insert_with(|| Etat { lignes: VecDeque::new(), suivant: 1, demande: Instant::now(), actif: false, erreur: None });
    j.demande = Instant::now();
    if !j.actif {
        j.actif = true;
        j.erreur = None;
        tokio::spawn(lire(provider.clone()));
    }
    let neuves: Vec<&Value> = j.lignes.iter().filter(|l| l[0].as_u64().unwrap_or(0) > depuis).collect();
    let debut = neuves.len().saturating_sub(max.clamp(1, 2_000));
    json!({
        "lignes": neuves[debut..],
        "suivant": j.suivant - 1,
        "actif": j.actif,
        "erreur": j.erreur,
        "garde": GARDE,
    })
}

#[cfg(test)]
mod essais {
    #[test]
    fn noms_courts() {
        assert_eq!(super::court("/usr/libexec/locationd"), "locationd");
        assert_eq!(super::court("SpringBoard"), "SpringBoard");
    }
}
