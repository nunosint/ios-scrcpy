//! Forfaits des iPhones : consommation, date de remise à zéro et facture, lues chez l'opérateur (Free Mobile, Auchan
//! Telecom) avec l'identifiant du compte, seulement quand on le demande.
//!
//! Chaque compte est relié à son iPhone par l'ICCID de la puce ou par le numéro de la ligne, retrouvés dans ce que
//! répond l'opérateur ; si rien ne correspond, la personne choisit l'iPhone.
//!
//! Les comptes sont dans ~/.config/scx/forfaits.json, lisible par la personne seule (comme la session Apple). Le mot de
//! passe ne ressort jamais vers l'interface.

use crate::{Etat, maison};
use reqwest::{Client, Method, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

const AUCHAN_OAUTH: &str = "https://oauth2.auchantelecom.fr/realms/maya/protocol/openid-connect/token";
const AUCHAN_API: &str = "https://espace-client.auchantelecom.fr/api";
const FREE_API: &str = "https://mobile.free.fr/account/api";
const JOUR_MS: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Operateur {
    Free,
    Auchan,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Compte {
    operateur: Operateur,
    login: String,
    mdp: String,
    /// Free : cet ordinateur est « de confiance », plus de code par SMS
    #[serde(default)]
    confiance: Option<String>,
    /// iPhone relié
    #[serde(default)]
    udid: Option<String>,
    /// choisi par la personne : la lecture suivante n'y touche plus
    #[serde(default)]
    choisi: bool,
    /// dernière lecture réussie
    #[serde(default)]
    conso: Option<Conso>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Conso {
    utilise_go: Option<f64>,
    total_go: Option<f64>,
    /// date de remise à zéro, telle que l'opérateur la donne (millisecondes ou texte)
    remise_a_zero: Value,
    facture: Option<f64>,
    facture_date: Value,
    prelevement: Value,
    /// heure de la lecture, en millisecondes
    lu: i64,
}

/// La puce d'un iPhone de la flotte, donnée par l'interface.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Puce {
    udid: String,
    #[serde(default)]
    numero: Option<String>,
    #[serde(default)]
    iccid: Option<String>,
}

/// Free attend le code reçu par SMS : compte → (jeton provisoire, identifiant du code)
static ATTENTES: Mutex<Option<HashMap<String, (String, Value)>>> = Mutex::const_new(None);
/// une seule lecture-écriture du fichier à la fois
static FICHIER: Mutex<()> = Mutex::const_new(());

enum Lecture {
    Faite { conso: Conso, reponses: Vec<Value>, confiance: Option<String> },
    Code { jeton: String, id: Value },
}

impl Compte {
    fn id(&self) -> String {
        id(self.operateur, &self.login)
    }
    fn public(&self) -> Value {
        json!({"id": self.id(), "operateur": self.operateur, "login": self.login, "udid": self.udid, "conso": self.conso})
    }
}

fn id(o: Operateur, login: &str) -> String {
    format!("{}:{}", if o == Operateur::Free { "free" } else { "auchan" }, login.trim().to_lowercase())
}

fn maintenant() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

// ------------------------------------------------------------ fichier

fn chemin() -> PathBuf {
    maison().join(".config/scx/forfaits.json")
}

fn lire() -> Result<Vec<Compte>, String> {
    match std::fs::read(chemin()) {
        Ok(o) => serde_json::from_slice(&o).map_err(|_| "forfaits.json est illisible : les comptes n'ont pas été touchés".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("forfaits.json : {e}")),
    }
}

fn ecrire(comptes: &[Compte]) -> Result<(), String> {
    let cible = chemin();
    let provisoire = cible.with_extension("json.nouveau");
    let faire = || -> std::io::Result<()> {
        std::fs::create_dir_all(cible.parent().expect("dossier"))?;
        let _ = std::fs::remove_file(&provisoire);
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        std::io::Write::write_all(&mut o.open(&provisoire)?, &serde_json::to_vec_pretty(comptes)?)?;
        std::fs::rename(&provisoire, &cible)
    };
    faire().map_err(|e| format!("forfaits.json : {e}"))
}

/// Change un compte (ajouté s'il n'existe pas) sans perdre ce qu'une autre lecture a écrit entre-temps.
async fn changer(compte: &Compte, faire: impl FnOnce(&mut Compte)) -> Result<Value, String> {
    let _garde = FICHIER.lock().await;
    let mut comptes = lire()?;
    let i = comptes.iter().position(|c| c.id() == compte.id()).unwrap_or_else(|| {
        comptes.push(compte.clone());
        comptes.len() - 1
    });
    faire(&mut comptes[i]);
    ecrire(&comptes)?;
    Ok(comptes[i].public())
}

fn trouver(id: &str) -> Result<Compte, String> {
    lire()?.into_iter().find(|c| c.id() == id).ok_or_else(|| "ce compte n'est plus enregistré".into())
}

// ------------------------------------------------------------ relier à un iPhone

/// 0612345678, +33 6 12 34 56 78, 0033612345678 → 612345678 (mobiles français seulement)
fn numero(texte: &str) -> Option<String> {
    if texte.chars().any(|c| !(c.is_ascii_digit() || " .-+()".contains(c))) {
        return None;
    }
    let c: String = texte.chars().filter(char::is_ascii_digit).collect();
    let court = c.strip_prefix("0033").or_else(|| c.strip_prefix("33").filter(|r| r.len() >= 9)).unwrap_or(&c);
    let court = court.strip_prefix('0').unwrap_or(court);
    (court.len() == 9 && court.starts_with(['6', '7'])).then(|| court.to_owned())
}

/// ICCID sans sa clé de contrôle : selon les systèmes, il a 19 ou 20 chiffres (ou un F à la fin).
fn iccid(texte: &str) -> Option<String> {
    let c: String = texte.trim().trim_end_matches(['F', 'f']).to_owned();
    ((18..=20).contains(&c.len()) && c.starts_with("89") && c.bytes().all(|b| b.is_ascii_digit())).then(|| c[..18].to_owned())
}

fn textes(v: &Value, faire: &mut impl FnMut(&str)) {
    match v {
        Value::String(s) => faire(s),
        Value::Number(n) => faire(&n.to_string()),
        Value::Array(a) => a.iter().for_each(|x| textes(x, faire)),
        Value::Object(o) => o.values().for_each(|x| textes(x, faire)),
        _ => {}
    }
}

/// L'iPhone de ce compte : d'abord la puce, sinon le numéro. Deux iPhones possibles (numéro de contact d'une autre
/// ligne, par exemple) : on ne choisit pas à la place de la personne.
fn relier(reponses: &[Value], puces: &[Puce]) -> Option<String> {
    let (mut cartes, mut numeros) = (Vec::new(), Vec::new());
    for r in reponses {
        textes(r, &mut |t| {
            cartes.extend(iccid(t));
            numeros.extend(numero(t));
        });
    }
    let seul = |va: &dyn Fn(&Puce) -> bool| {
        let mut l: Vec<&str> = puces.iter().filter(|p| va(p)).map(|p| p.udid.as_str()).collect();
        l.sort_unstable();
        l.dedup();
        (l.len() == 1).then(|| l[0].to_owned())
    };
    seul(&|p| p.iccid.iter().flat_map(|x| x.split(',')).filter_map(iccid).any(|x| cartes.contains(&x)))
        .or_else(|| seul(&|p| p.numero.as_deref().and_then(numero).is_some_and(|n| numeros.contains(&n))))
}

// ------------------------------------------------------------ appels

/// (code HTTP, JSON). Les erreurs ne citent jamais la requête : elle porte le mot de passe ou le jeton.
async fn appeler(r: RequestBuilder, qui: &str) -> Result<(u16, Value), String> {
    let rep = r.timeout(Duration::from_secs(20)).send().await.map_err(|e| {
        if e.is_timeout() { format!("{qui} ne répond pas") } else { format!("{qui} est injoignable") }
    })?;
    let code = rep.status().as_u16();
    Ok((code, rep.json().await.unwrap_or(Value::Null)))
}

fn refus(code: u16, qui: &str) -> String {
    match code {
        400 | 401 | 403 => format!("{qui} refuse cet identifiant ou ce mot de passe"),
        429 => format!("{qui} demande d'attendre avant de réessayer"),
        _ => format!("{qui} répond une erreur ({code})"),
    }
}

fn nombre(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}

async fn lire_auchan(http: &Client, c: &Compte) -> Result<Lecture, String> {
    const QUI: &str = "Auchan Telecom";
    let mut formulaire = reqwest::Url::parse("http://x/").expect("adresse fixe");
    formulaire.query_pairs_mut().extend_pairs([
        ("grant_type", "password"),
        ("client_id", "wsc-frontend"),
        ("scope", "openid"),
        ("username", &c.login),
        ("password", &c.mdp),
    ]);
    let corps = formulaire.query().unwrap_or_default().to_owned();
    let (code, v) = appeler(http.post(AUCHAN_OAUTH).header("Content-Type", "application/x-www-form-urlencoded").body(corps), QUI).await?;
    let jeton = v["access_token"].as_str().ok_or_else(|| refus(code, QUI))?.to_owned();
    let api = async |chemin: &str, corps: Option<Value>| -> Result<Value, String> {
        let mut r = http
            .request(if corps.is_some() { Method::POST } else { Method::GET }, format!("{AUCHAN_API}{chemin}"))
            .bearer_auth(&jeton)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .header("Brand-Code", "10")
            .header("x-source", "LM-WSC")
            .header("Collation", "fr")
            .header("x-session-id", "scx");
        if let Some(c) = corps {
            r = r.body(c.to_string());
        }
        Ok(appeler(r, QUI).await?.1)
    };
    let client = api("/auth/inquireUser", None).await?;
    let no_client = client["data"]["customerId"].as_i64().ok_or("Auchan Telecom ne donne pas le dossier de ce compte")?;
    let facturation = api(&format!("/bpug/customer/inquire/billingAccounts/{no_client}?withOnboardingInformation=false"), None).await?;
    let ligne = &facturation[0]["customerBillingAccount"];
    let no_ligne = ligne["accountId"].as_i64().ok_or("Auchan Telecom ne donne aucune ligne pour ce compte")?;
    let no_facture = ligne["parentCustomerAccountId"].as_i64().unwrap_or(no_ligne);
    let t = maintenant();
    let (usage, cycle, factures) = tokio::join!(
        api("/maya/account/inquireCurrentConsumptionDetail", Some(json!({"accountId": no_ligne}))),
        api(
            "/maya/account/inquireNextBillCycleStartDate",
            Some(json!({"billAcctId": no_ligne, "startDate": t - 90 * JOUR_MS, "endDate": t + 400 * JOUR_MS}))
        ),
        api(
            "/maya/account/invoices",
            Some(json!({"billAcctId": no_facture, "invoiceRunType": "onCycle", "numberOfInvoice": 1,
                "recurringInvoiceAmountNotRequired": true, "excludeRecurringInvoiceAmount": true, "onlyOpenInvoice": false}))
        ),
    );
    let usage = usage?;
    // la facture et le cycle sont en plus : leur absence ne cache pas la consommation
    let conso = conso_auchan(&usage, &cycle.unwrap_or_default(), &factures.unwrap_or_default());
    if conso.utilise_go.is_none() && conso.total_go.is_none() {
        return Err("Auchan Telecom ne donne pas la consommation de cette ligne".into());
    }
    Ok(Lecture::Faite { conso, reponses: vec![client, facturation, usage], confiance: None })
}

fn conso_auchan(usage: &Value, cycle: &Value, factures: &Value) -> Conso {
    let internet = |liste: &Value| {
        liste.as_array()?.iter().rfind(|x| x["prodSpecCategory"] == "dataBucket" && x["roaming"] != true).and_then(|x| nombre(&x["amount"]))
    };
    let f = &factures[0];
    Conso {
        utilise_go: internet(&usage["currentPlanUsage"]),
        total_go: internet(&usage["maximumPlanUsage"]),
        remise_a_zero: cycle["nextBillCycleStartDate"].clone(),
        facture: nombre(&f["price"]),
        facture_date: f["invoiceDate"].clone(),
        prelevement: if f["upcomingCollectionDate"].is_null() { f["paidDate"].clone() } else { f["upcomingCollectionDate"].clone() },
        lu: maintenant(),
    }
}

fn free(http: &Client, methode: Method, chemin: &str) -> RequestBuilder {
    http.request(methode, format!("{FREE_API}{chemin}")).header("User-Agent", "MonCompteFree/3.5.6").header("Content-Type", "application/json")
}

async fn lire_free(http: &Client, c: &Compte) -> Result<Lecture, String> {
    const QUI: &str = "Free Mobile";
    let mut corps = json!({"username": c.login, "password": c.mdp});
    if let Some(t) = &c.confiance {
        corps["trustedUuid"] = json!(t);
    }
    let (code, v) = appeler(free(http, Method::POST, "/auth/login").body(corps.to_string()), QUI).await?;
    if !(200..300).contains(&code) {
        return Err(refus(code, QUI));
    }
    let jeton = v["accessToken"].as_str().ok_or("Free Mobile n'ouvre pas la session")?.to_owned();
    if !v["otpId"].is_null() && !v["type2FA"].is_null() {
        return Ok(Lecture::Code { jeton, id: v["otpId"].clone() });
    }
    lire_free_ouvert(http, &c.login, &jeton, None, vec![v]).await
}

/// Le code reçu par SMS : ouvre la session et rend cet ordinateur « de confiance ».
async fn code_free(http: &Client, c: &Compte, jeton: &str, id: &Value, code: &str) -> Result<Lecture, String> {
    let n: u64 = code.trim().parse().map_err(|_| "le code est fait de chiffres")?;
    let corps = json!({"codeOtp": n, "idOtp": id, "isTrusted": true}).to_string();
    let (http_code, v) = appeler(free(http, Method::POST, "/auth/otp").bearer_auth(jeton).body(corps), "Free Mobile").await?;
    if !(200..300).contains(&http_code) {
        return Err(if http_code < 500 { "Free Mobile refuse ce code".into() } else { refus(http_code, "Free Mobile") });
    }
    let jeton = v["accessToken"].as_str().ok_or("Free Mobile n'ouvre pas la session")?.to_owned();
    let confiance = v["trustUuid"].as_str().map(str::to_owned);
    lire_free_ouvert(http, &c.login, &jeton, confiance, vec![v]).await
}

async fn lire_free_ouvert(http: &Client, login: &str, jeton: &str, confiance: Option<String>, mut reponses: Vec<Value>) -> Result<Lecture, String> {
    const QUI: &str = "Free Mobile";
    let lire = async |suite: &str| appeler(free(http, Method::GET, &format!("/subscriber/{login}{suite}")).bearer_auth(jeton), QUI).await;
    let (abonne, usage, factures) = tokio::join!(lire(""), lire("/consumption"), lire("/document/invoices"));
    let (code, usage) = usage?;
    let conso = conso_free(&usage, &factures.map(|f| f.1).unwrap_or_default());
    if conso.utilise_go.is_none() {
        return Err(if code == 200 { "Free Mobile ne donne pas la consommation de cette ligne".into() } else { refus(code, QUI) });
    }
    // l'abonné ne sert qu'à retrouver la ligne
    reponses.extend(abonne.ok().map(|a| a.1));
    reponses.push(usage);
    Ok(Lecture::Faite { conso, reponses, confiance })
}

fn conso_free(usage: &Value, factures: &Value) -> Conso {
    let f = &factures["invoices"][0];
    Conso {
        utilise_go: usage["national"]["consumption"]["data"].as_f64().map(|o| (o / 1e7).round() / 100.0),
        // Free ne donne pas le plafond du forfait : on ne l'invente pas
        total_go: None,
        remise_a_zero: usage["resetPeriod"].clone(),
        facture: f["amount"].as_f64().map(|c| c.round() / 100.0),
        facture_date: f["date"].clone(),
        prelevement: Value::Null,
        lu: maintenant(),
    }
}

// ------------------------------------------------------------ commandes

async fn ranger(compte: &Compte, lecture: Lecture, puces: &[Puce]) -> Result<Value, String> {
    match lecture {
        Lecture::Faite { conso, reponses, confiance } => {
            let udid = relier(&reponses, puces);
            changer(compte, |c| {
                c.mdp = compte.mdp.clone();
                c.conso = Some(conso);
                if confiance.is_some() {
                    c.confiance = confiance;
                }
                if !c.choisi && udid.is_some() {
                    c.udid = udid;
                }
            })
            .await
        }
        Lecture::Code { jeton, id } => {
            ATTENTES.lock().await.get_or_insert_default().insert(compte.id(), (jeton, id));
            let mut v = changer(compte, |c| c.mdp = compte.mdp.clone()).await?;
            v["code"] = json!(true);
            Ok(v)
        }
    }
}

async fn relever(http: &Client, compte: &Compte, puces: &[Puce]) -> Result<Value, String> {
    let lecture = match compte.operateur {
        Operateur::Free => lire_free(http, compte).await?,
        Operateur::Auchan => lire_auchan(http, compte).await?,
    };
    ranger(compte, lecture, puces).await
}

/// Les comptes enregistrés et leur dernière lecture, sans les mots de passe.
#[tauri::command]
pub fn forfaits() -> Result<Value, String> {
    Ok(lire()?.iter().map(Compte::public).collect())
}

/// Enregistre un compte : seulement si l'opérateur accepte l'identifiant.
#[tauri::command]
pub async fn forfait_ajouter(etat: tauri::State<'_, Etat>, operateur: Operateur, login: String, mdp: String, puces: Vec<Puce>) -> Result<Value, String> {
    let login = login.trim().to_owned();
    if login.is_empty() || mdp.is_empty() {
        return Err("identifiant et mot de passe attendus".into());
    }
    if operateur == Operateur::Free && !login.bytes().all(|b| b.is_ascii_digit()) {
        return Err("l'identifiant Free Mobile est fait de chiffres".into());
    }
    let compte = trouver(&id(operateur, &login)).map(|c| Compte { mdp: mdp.clone(), ..c }).unwrap_or(Compte {
        operateur,
        login,
        mdp,
        confiance: None,
        udid: None,
        choisi: false,
        conso: None,
    });
    relever(&etat.http, &compte, &puces).await
}

#[tauri::command]
pub async fn forfait_lire(etat: tauri::State<'_, Etat>, id: String, puces: Vec<Puce>) -> Result<Value, String> {
    relever(&etat.http, &trouver(&id)?, &puces).await
}

#[tauri::command]
pub async fn forfait_code(etat: tauri::State<'_, Etat>, id: String, code: String, puces: Vec<Puce>) -> Result<Value, String> {
    let compte = trouver(&id)?;
    let attente = ATTENTES.lock().await.as_ref().and_then(|a| a.get(&id).cloned());
    let (jeton, otp) = attente.ok_or("ce code n'est plus attendu : relance la lecture")?;
    let lecture = code_free(&etat.http, &compte, &jeton, &otp, &code).await?;
    if let Some(a) = ATTENTES.lock().await.as_mut() {
        a.remove(&id);
    }
    ranger(&compte, lecture, &puces).await
}

/// Choix de la personne ; vide : de nouveau automatique.
#[tauri::command]
pub async fn forfait_relier(id: String, udid: String) -> Result<Value, String> {
    changer(&trouver(&id)?, |c| {
        c.choisi = !udid.is_empty();
        c.udid = c.choisi.then_some(udid);
    })
    .await
}

#[tauri::command]
pub async fn forfait_retirer(id: String) -> Result<(), String> {
    let _garde = FICHIER.lock().await;
    let mut comptes = lire()?;
    comptes.retain(|c| c.id() != id);
    ecrire(&comptes)
}

#[cfg(test)]
mod essais {
    use super::*;

    fn puce(udid: &str, numero: &str, iccid: &str) -> Puce {
        let o = |t: &str| (!t.is_empty()).then(|| t.to_owned());
        Puce { udid: udid.into(), numero: o(numero), iccid: o(iccid) }
    }

    #[test]
    fn numeros_et_iccid() {
        for t in ["0612345678", "+33 6 12 34 56 78", "33612345678", "0033612345678", "06.12.34.56.78", "+33 (0)6 12 34 56 78"] {
            assert_eq!(numero(t).as_deref(), Some("612345678"), "{t}");
        }
        for t in ["0142345678", "1765000000000", "12345678", "a0612345678", "2026-12-15", ""] {
            assert_eq!(numero(t), None, "{t}");
        }
        // 19 chiffres, 20 chiffres ou F final : la même puce
        assert_eq!(iccid("8933150000000000001"), iccid("89331500000000000012"));
        assert_eq!(iccid("8933150000000000001F"), iccid("8933150000000000001"));
        assert_eq!(iccid("1234567890123456789"), None);
    }

    #[test]
    fn compte_relie_a_son_iphone() {
        let puces = [puce("A", "+33 6 11 11 11 11", ""), puce("B", "", "8933150000000000001"), puce("C", "0622222222", "8933200000000000009")];
        assert_eq!(relier(&[json!({"a": [{"msisdn": "0611111111"}]})], &puces).as_deref(), Some("A"));
        // la puce passe avant le numéro (ici un numéro de contact)
        assert_eq!(relier(&[json!({"contact": "0611111111", "sim": "89331500000000000015"})], &puces).as_deref(), Some("B"));
        assert_eq!(relier(&[json!({"tel": 33622222222u64})], &puces).as_deref(), Some("C"));
        // deux iPhones possibles, ou aucun : pas de choix au hasard
        assert_eq!(relier(&[json!(["0611111111", "0622222222"])], &puces), None);
        assert_eq!(relier(&[json!({"tel": "0699999999"})], &puces), None);
    }

    #[test]
    fn lectures_des_operateurs() {
        let usage = json!({
            "currentPlanUsage": [{"prodSpecCategory": "dataBucket", "amount": 9, "roaming": true}, {"prodSpecCategory": "dataBucket", "amount": "3.5"}, {"prodSpecCategory": "voice", "amount": 12}],
            "maximumPlanUsage": [{"prodSpecCategory": "dataBucket", "amount": 60, "roaming": false}],
        });
        let c = conso_auchan(&usage, &json!({"nextBillCycleStartDate": 1_766_000_000_000i64}), &json!([{"price": 5.99, "paidDate": 1}]));
        assert_eq!((c.utilise_go, c.total_go, c.facture), (Some(3.5), Some(60.0), Some(5.99)));
        assert_eq!((c.remise_a_zero, c.prelevement), (json!(1_766_000_000_000i64), json!(1)));
        let c = conso_free(&json!({"national": {"consumption": {"data": 1_234_567_890u64}}, "resetPeriod": "2026-12-28"}), &json!({"invoices": [{"amount": 199}]}));
        assert_eq!((c.utilise_go, c.total_go, c.facture), (Some(1.23), None, Some(1.99)));
        // réponses vides : rien d'inventé
        assert_eq!(conso_auchan(&Value::Null, &Value::Null, &Value::Null).utilise_go, None);
        assert_eq!(conso_free(&Value::Null, &Value::Null).utilise_go, None);
    }

    /// Les deux opérateurs répondent en HTTPS (sans identifiant) : `cargo test -p scx-app operateurs_joignables -- --ignored`
    #[tokio::test]
    #[ignore = "réseau"]
    async fn operateurs_joignables() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = Client::default();
        for (url, qui) in [(AUCHAN_OAUTH.replace("/protocol/openid-connect/token", ""), "Auchan"), (format!("{FREE_API}/subscriber/0/consumption"), "Free")] {
            let (code, _) = appeler(http.get(url).header("User-Agent", "MonCompteFree/3.5.6"), qui).await.unwrap();
            println!("{qui} {code}");
            assert!(code < 500, "{qui} : {code}");
        }
    }

    #[test]
    fn mot_de_passe_jamais_rendu() {
        let c = Compte { operateur: Operateur::Free, login: "12345678".into(), mdp: "secret-mdp".into(), confiance: Some("secret-uuid".into()), udid: None, choisi: false, conso: None };
        assert!(!c.public().to_string().contains("secret"));
        assert_eq!(c.id(), "free:12345678");
    }
}
