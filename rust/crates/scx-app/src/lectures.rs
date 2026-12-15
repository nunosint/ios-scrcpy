//! Lire toutes les machines sans attendre la plus lente : une machine éteinte met jusqu'à 10 s à le dire, et elle
//! retardait l'affichage de toutes les autres, à l'ouverture comme à chaque rafraîchissement.
//! Chaque machine est lue dans sa propre tâche ; l'appelant prend ce qui est arrivé, le reste suit à l'appel d'après.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use serde_json::Value;

/// Machine jamais lue, ou injoignable la dernière fois : on n'attend pas plus.
const COURTE: Duration = Duration::from_millis(150);
/// Machine qui répondait : sa réponse fraîche vaut ce délai.
const LONGUE: Duration = Duration::from_millis(2500);

#[derive(Default)]
struct Tenue {
    en_cours: HashMap<String, Shared<BoxFuture<'static, ()>>>,
    derniers: HashMap<String, Value>,
}

#[derive(Default, Clone)]
pub struct Lectures(Arc<Mutex<Tenue>>);

/// Ce qu'on sait d'une machine : sa réponse du moment, la précédente (elle tarde), ou rien encore.
#[derive(Debug, Clone, PartialEq)]
pub enum Lu {
    Frais(Value),
    Ancien(Value),
    Attente,
}

impl Lectures {
    /// Une seule lecture à la fois par machine : un appel pendant ce temps attend la même.
    pub async fn lire<F>(&self, cle: String, lecture: F) -> Lu
    where
        F: Future<Output = Value> + Send + 'static,
    {
        let (tache, patience) = {
            let mut t = self.0.lock().unwrap();
            let patience = if t.derniers.get(&cle).is_some_and(|v| v["ok"] == true) { LONGUE } else { COURTE };
            let tache = match t.en_cours.get(&cle) {
                Some(en_cours) => en_cours.clone(),
                None => {
                    let (tenue, c) = (self.0.clone(), cle.clone());
                    let travail = tokio::spawn(async move {
                        // retirée même si la lecture panique : sinon la machine ne serait plus jamais relue
                        let lu = std::panic::AssertUnwindSafe(lecture).catch_unwind().await;
                        let mut t = tenue.lock().unwrap();
                        t.en_cours.remove(&c);
                        if let Ok(v) = lu {
                            t.derniers.insert(c, v);
                        }
                    });
                    let tache = travail.map(|_| ()).boxed().shared();
                    t.en_cours.insert(cle.clone(), tache.clone());
                    tache
                }
            };
            (tache, patience)
        };
        let a_temps = tokio::time::timeout(patience, tache).await.is_ok();
        match self.0.lock().unwrap().derniers.get(&cle).cloned() {
            Some(v) if a_temps => Lu::Frais(v),
            Some(v) => Lu::Ancien(v),
            None => Lu::Attente,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    async fn apres(ms: u64, v: Value) -> Value {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        v
    }

    #[tokio::test]
    async fn machine_eteinte_ne_retarde_pas_les_autres() {
        let l = Lectures::default();
        let debut = Instant::now();
        let (mac, lab) = tokio::join!(l.lire("mac".into(), apres(20, json!({"ok": true}))), l.lire("lab".into(), apres(600, json!({"ok": false}))));
        assert_eq!((mac, lab), (Lu::Frais(json!({"ok": true})), Lu::Attente));
        assert!(debut.elapsed() < Duration::from_millis(500), "{:?}", debut.elapsed());
        // la lecture continue derrière, et sert à l'appel suivant
        tokio::time::sleep(Duration::from_millis(700)).await;
        let debut = Instant::now();
        assert_eq!(l.lire("lab".into(), apres(600, json!({"ok": false}))).await, Lu::Ancien(json!({"ok": false})));
        assert!(debut.elapsed() < Duration::from_millis(500));
    }

    #[tokio::test]
    async fn machine_joignable_toujours_relue_fraiche() {
        let l = Lectures::default();
        assert_eq!(l.lire("a".into(), apres(0, json!({"ok": true, "n": 1}))).await, Lu::Frais(json!({"ok": true, "n": 1})));
        // plus lente que la patience courte : attendue quand même, pour ne pas montrer l'état d'avant un geste
        assert_eq!(l.lire("a".into(), apres(400, json!({"ok": true, "n": 2}))).await, Lu::Frais(json!({"ok": true, "n": 2})));
    }

    #[tokio::test]
    async fn une_seule_lecture_a_la_fois_et_reprise_apres_panique() {
        let l = Lectures::default();
        let n = Arc::new(AtomicUsize::new(0));
        let compter = || {
            let n = n.clone();
            async move {
                n.fetch_add(1, Ordering::SeqCst);
                apres(300, json!({"ok": true})).await
            }
        };
        tokio::join!(l.lire("a".into(), compter()), l.lire("a".into(), compter()));
        assert_eq!(n.load(Ordering::SeqCst), 1);
        assert_eq!(l.lire("b".into(), async { panic!("essai") }).await, Lu::Attente);
        assert_eq!(l.lire("b".into(), apres(0, json!(1))).await, Lu::Frais(json!(1)));
    }
}
