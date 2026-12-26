//! La page de la session et son API : mêmes chemins, mêmes réponses et mêmes règles d'accès que la session Python
//! (jeton par l'adresse ou le cookie, ordres seulement depuis la page elle-même, hôte local vérifié).

use crate::diffusion::{Abonne, Demande, Diffuseur};
use crate::doigt::Ordre;
use crate::outils;
use crate::session::{Session, journal};
use anyhow::Result;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

pub const PAGE: &str = include_str!("../session.html");

#[derive(Clone)]
struct Etat {
    s: Arc<Session>,
    port: u16,
}

pub async fn ecouter(ecoute: &str, port: u16) -> Result<(tokio::net::TcpListener, u16)> {
    let l = tokio::net::TcpListener::bind((ecoute, port)).await?;
    let p = l.local_addr()?.port();
    Ok((l, p))
}

pub async fn servir(ecouteur: tokio::net::TcpListener, s: Arc<Session>) -> Result<()> {
    let port = ecouteur.local_addr()?.port();
    let app = Router::new().fallback(principal).with_state(Etat { s, port });
    // TCP_NODELAY, comme octo : chaque image part tout de suite (Nagle retenait les petits paquets jusqu'à
    // l'accusé de réception du précédent : images en rafales, puis des trous)
    use axum::serve::ListenerExt;
    let ecouteur = ecouteur.tap_io(|tcp| {
        let _ = tcp.set_nodelay(true);
    });
    axum::serve(ecouteur, app).await?;
    Ok(())
}

fn local(e: &Etat) -> bool {
    matches!(e.s.o.ecoute.as_str(), "127.0.0.1" | "localhost")
}

fn requete(uri: &axum::http::Uri) -> Vec<(String, String)> {
    uri.query()
        .map(|q| {
            q.split('&')
                .filter(|p| !p.is_empty())
                .map(|p| {
                    let (k, v) = p.split_once('=').unwrap_or((p, ""));
                    (decoder(k), decoder(v))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn decoder(s: &str) -> String {
    let o = s.as_bytes();
    let mut sortie = Vec::with_capacity(o.len());
    let mut i = 0;
    while i < o.len() {
        match o[i] {
            b'+' => sortie.push(b' '),
            b'%' if i + 2 < o.len() => {
                if let Ok(n) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    sortie.push(n);
                    i += 2;
                } else {
                    sortie.push(b'%');
                }
            }
            c => sortie.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&sortie).into_owned()
}

fn jeton_recu(uri: &axum::http::Uri, h: &HeaderMap) -> String {
    if let Some((_, v)) = requete(uri).into_iter().find(|(k, v)| k == "jeton" && !v.is_empty()) {
        return v;
    }
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|c| c.to_str().ok())
        .flat_map(|c| c.split(';'))
        .find_map(|p| p.trim().strip_prefix("jeton=").map(str::to_owned))
        .unwrap_or_default()
}

fn egal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// « proprietaire », « equipe » (--jeton-equipe : ni volume, ni redémarrage, ni mode maître, ni réglages de
/// ferme) ou None.
fn role(e: &Etat, uri: &axum::http::Uri, h: &HeaderMap) -> Option<&'static str> {
    role_pour(e.s.jeton.as_deref(), e.s.jeton_equipe.as_deref(), &jeton_recu(uri, h))
}

fn role_pour(jeton: Option<&str>, equipe: Option<&str>, recu: &str) -> Option<&'static str> {
    let Some(j) = jeton else { return Some("proprietaire") };
    if egal(recu.as_bytes(), j.as_bytes()) {
        return Some("proprietaire");
    }
    equipe.filter(|q| !q.is_empty() && egal(recu.as_bytes(), q.as_bytes())).map(|_| "equipe")
}

/// Les ordres (WebSocket, POST) viennent-ils de la page elle-même ? Un autre site ouvert dans le navigateur
/// pourrait sinon piloter l'iPhone par 127.0.0.1.
fn meme_origine(e: &Etat, h: &HeaderMap) -> bool {
    let origine = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or("");
    let hote = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    origine == format!("http://{hote}") || ((!local(e) || hote_public(hote)) && origine == format!("https://{hote}"))
}

/// Le nom que la ferme publie en https (Tailscale Serve, SCX_HOTE_PUBLIC) : la session n'écoute que 127.0.0.1, mais
/// le navigateur arrive sous ce nom (serveur Windows). Tout autre nom reste refusé.
fn hote_public(hote: &str) -> bool {
    static NOM: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| std::env::var("SCX_HOTE_PUBLIC").unwrap_or_default());
    est_hote_public(hote, &NOM)
}

fn est_hote_public(hote: &str, public: &str) -> bool {
    let (nom, port) = hote.split_once(':').unwrap_or((hote, "443"));
    !public.is_empty() && nom.eq_ignore_ascii_case(public) && port.parse::<u16>().is_ok()
}

/// Une adresse de cette machine, quel que soit le port : l'app d'une autre machine arrive par un tunnel SSH, dont
/// le port n'est pas celui de la session. Un site piégé (DNS rebinding) garde son propre nom, donc il est refusé.
fn hote_local(hote: &str) -> bool {
    let (nom, port) = hote.split_once(':').unwrap_or((hote, "80"));
    matches!(nom, "127.0.0.1" | "localhost") && port.parse::<u16>().is_ok()
}

/// En local, seulement 127.0.0.1/localhost et le nom publié par la ferme (DNS rebinding).
fn hote_permis(e: &Etat, h: &HeaderMap) -> bool {
    if !local(e) {
        return true;
    }
    let hote = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    hote_local(hote) || hote_public(hote)
}

/// Ce qu'on garde d'une demande dans le journal : jamais ce qui est tapé (mots de passe compris), sa longueur seulement.
fn pour_journal(c: &Value) -> String {
    let mut c = c.clone();
    if let Some(o) = c.as_object_mut() {
        for (cle, v) in o.iter_mut() {
            if ["texte", "text", "code", "mot_de_passe", "mdp", "password", "jeton", "presse_papiers", "contenu", "url"].contains(&cle.as_str()) {
                *v = json!(format!("({} car.)", v.as_str().map_or(0, |t| t.chars().count())));
            }
        }
    }
    c.to_string().chars().take(120).collect()
}

#[cfg(test)]
#[test]
fn journal_sans_texte_tape() {
    let l = pour_journal(&json!({"texte": "secret", "nom": "verrouiller"}));
    assert!(!l.contains("secret") && l.contains("(6 car.)") && l.contains("verrouiller"), "{l}");
}

fn json_rep(code: StatusCode, v: Value) -> Response {
    (code, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], v.to_string()).into_response()
}

fn erreur(code: StatusCode, texte: impl Into<String>) -> Response {
    json_rep(code, json!({"erreur": texte.into()}))
}

async fn principal(State(e): State<Etat>, req: Request) -> Response {
    let (mut parts, corps) = req.into_parts();
    if !hote_permis(&e, &parts.headers) {
        return erreur(StatusCode::FORBIDDEN, "adresse refusée");
    }
    let Some(role) = role(&e, &parts.uri, &parts.headers) else {
        return if parts.method == Method::GET {
            (StatusCode::FORBIDDEN, "Jeton requis : ouvre l'adresse avec ?jeton=...").into_response()
        } else {
            erreur(StatusCode::FORBIDDEN, "jeton requis")
        };
    };
    let chemin = parts.uri.path().to_owned();
    if parts.method == Method::GET && chemin == "/ws" {
        if !meme_origine(&e, &parts.headers) {
            return erreur(StatusCode::FORBIDDEN, "origine refusée");
        }
        if e.s.o.lecture_seule {
            return erreur(StatusCode::FORBIDDEN, "pas de doigt HID");
        }
        return match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
            Ok(ws) => ws.on_upgrade(move |socket| websocket(e, socket, role)),
            Err(r) => r.into_response(),
        };
    }
    match parts.method {
        Method::GET => get(&e, &chemin, &parts.uri, &parts.headers, role).await,
        Method::POST => {
            if !meme_origine(&e, &parts.headers) {
                return erreur(StatusCode::FORBIDDEN, "origine refusée");
            }
            let type_ = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
            if type_.split(';').next().unwrap_or("").trim() != "application/json" {
                return erreur(StatusCode::UNSUPPORTED_MEDIA_TYPE, "JSON attendu");
            }
            let octets = axum::body::to_bytes(corps, 2 << 20).await.unwrap_or_default();
            let corps: Value = if octets.is_empty() { json!({}) } else { serde_json::from_slice(&octets).unwrap_or(json!({})) };
            let debut = std::time::Instant::now();
            let r = post(&e, &chemin, &corps, role).await;
            // un geste qui traîne se voit au journal, comme le retard de l'image
            if debut.elapsed() > Duration::from_millis(700) {
                journal(&format!("{chemin} : {} ms", debut.elapsed().as_millis()));
            }
            match r {
                Ok(r) => r,
                Err(err) => {
                    journal(&format!("{chemin} : {err:#}"));
                    erreur(StatusCode::INTERNAL_SERVER_ERROR, format!("{err:#}"))
                }
            }
        }
        _ => erreur(StatusCode::METHOD_NOT_ALLOWED, "méthode refusée"),
    }
}

async fn get(e: &Etat, chemin: &str, uri: &axum::http::Uri, h: &HeaderMap, role: &str) -> Response {
    let s = &e.s;
    match chemin {
        "/" => {
            // CoreDevice filme parfois avec des bandes : la page les retire seule (« auto »), comme la session Python
            let video = s.video();
            let rogner = if video == "coredevice" { "auto" } else { "non" };
            let config = json!({"controle": "HID", "lectureSeule": s.o.lecture_seule, "video": video, "montrerTouches": false,
                "titre": s.titre, "stats": false, "rogner": rogner, "proprietaire": role == "proprietaire"});
            let page = PAGE.replace("__CONFIG__", &config.to_string());
            let mut r = (StatusCode::OK, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], page).into_response();
            if s.jeton.is_some()
                && let Ok(v) = HeaderValue::from_str(&format!("jeton={}; HttpOnly; SameSite=Strict; Path=/", jeton_recu(uri, h)))
            {
                r.headers_mut().insert(header::SET_COOKIE, v);
            }
            r
        }
        "/flux" => flux(s.diffuseur.clone(), requete(uri).iter().any(|(k, _)| k == "apercu")),
        "/sante" => json_rep(StatusCode::OK, s.sante().await),
        "/infos" => match s.infos().await {
            Ok(v) => json_rep(StatusCode::OK, v),
            Err(err) => erreur(StatusCode::INTERNAL_SERVER_ERROR, format!("{err:#}")),
        },
        "/activite" => json_rep(StatusCode::OK, s.activite()),
        // écran verrouillé ? (WDA seulement ; null sans WDA) : la ferme n'ouvre pas un iPhone déjà ouvert
        "/verrouille" => {
            let v = if s.wda_actif() { json!(s.verrouille().await) } else { Value::Null };
            json_rep(StatusCode::OK, json!({"verrouille": v}))
        }
        "/note" => json_rep(StatusCode::OK, json!({"note": note(&s.o.udid, None)})),
        "/son" => {
            // une session audio CoreDevice s'ouvre : à arrêter en partant, quel que soit le mode vidéo
            s.media_ouvert.store(true, std::sync::atomic::Ordering::Relaxed);
            son(s.son.abonner())
        }
        "/arbre" => {
            if !s.wda_actif() {
                return erreur(StatusCode::SERVICE_UNAVAILABLE, "Arbre des éléments : WDA ne tourne pas. Relance avec --avec-wda (ou --video wda).");
            }
            let p = requete(uri).into_iter().find(|(k, _)| k == "profondeur").and_then(|(_, v)| v.parse().ok()).unwrap_or(30);
            match s.wda.arbre(p).await {
                Ok(a) => {
                    let mut l = Vec::new();
                    outils::lignes_arbre(&a, 0, &mut l);
                    json_rep(StatusCode::OK, json!({"lignes": l}))
                }
                Err(err) => erreur(StatusCode::INTERNAL_SERVER_ERROR, format!("Arbre des éléments : {err:#}")),
            }
        }
        "/vignette.jpg" => match s.capturer().await.and_then(|png| vignette(&png)) {
            Ok(jpg) => (StatusCode::OK, [(header::CONTENT_TYPE, "image/jpeg")], jpg).into_response(),
            Err(err) => erreur(StatusCode::INTERNAL_SERVER_ERROR, format!("{err:#}")),
        },
        "/capture.png" => match s.capturer().await {
            Ok(png) => {
                let nom = format!("capture-{}.png", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs());
                (StatusCode::OK, [(header::CONTENT_TYPE, "image/png".to_owned()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{nom}\""))], png)
                    .into_response()
            }
            Err(err) => erreur(StatusCode::INTERNAL_SERVER_ERROR, format!("{err:#}")),
        },
        _ => erreur(StatusCode::NOT_FOUND, "introuvable"),
    }
}

/// Vignette pour la flotte : 360 px de large en JPEG (une capture PNG pleine taille pèse 3 à 9 Mo)
fn vignette(png: &[u8]) -> Result<Vec<u8>> {
    let i = image::load_from_memory(png)?.thumbnail(360, 360 * 3).to_rgb8();
    let mut sortie = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut sortie, 72).encode_image(&i)?;
    Ok(sortie)
}

/// La note de l'iPhone, dans la mémoire de la session Python (~/.config/ios_scrcpy.json)
fn note(udid: &str, ecrire: Option<&str>) -> String {
    let cle = format!("note:{udid}");
    if let Some(n) = ecrire {
        crate::memoire::ecrire(&cle, json!(n.chars().take(4000).collect::<String>()));
    }
    crate::memoire::lire(&cle).as_str().unwrap_or("").to_owned()
}

/// Désabonne la page quand le corps de la réponse est abandonné (page fermée).
struct Garde {
    d: Arc<Diffuseur>,
    a: Arc<Abonne>,
}
impl Drop for Garde {
    fn drop(&mut self) {
        self.d.desabonner(&self.a);
    }
}

fn flux(d: Arc<Diffuseur>, apercu: bool) -> Response {
    let a = d.abonner(apercu);
    let garde = Garde { d, a };
    let flot = futures_util::stream::unfold(garde, |g| async move {
        let m = g.a.suivant().await?;
        Some((Ok::<Bytes, std::io::Error>(m), g))
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(flot))
        .unwrap()
}

/// Le son, en messages [longueur][PCM], tant que la page l'écoute (la page partie, le flux est lâché et
/// l'abonnement avec lui).
fn son(rx: tokio::sync::mpsc::Receiver<Bytes>) -> Response {
    let flot = futures_util::stream::unfold(rx, |mut rx| async move {
        let m = rx.recv().await?;
        Some((Ok::<Bytes, std::io::Error>(m), rx))
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(flot))
        .unwrap()
}

fn position(o: &Value) -> Option<(f64, f64)> {
    Some((o["x"].as_f64()?, o["y"].as_f64()?))
}

/// Un ordre « d » (poser), « m » (bouger) ou « u » (lever) au doigt du moment (refait à chaque relance de WDA).
fn ordre_doigt(s: &Session, o: &Value) -> Result<()> {
    let d = s.doigt().ok_or_else(|| anyhow::anyhow!("doigt HID en cours de relance"))?;
    let op = o["op"].as_str().unwrap_or("");
    let p = position(o);
    match (op, p) {
        ("u", p) => d.envoyer(Ordre::Lever(p))?,
        (_, None) => d.envoyer(Ordre::Lever(None))?, // sans position : le doigt se lève là où il est
        ("d", Some((x, y))) => d.envoyer(Ordre::Poser(x, y))?,
        ("m", Some((x, y))) => d.envoyer(Ordre::Bouger(x, y))?,
        _ => {}
    }
    if op != "u" {
        s.diffuseur.demander(Demande::Reveil);
    }
    Ok(())
}

async fn websocket(e: Etat, mut socket: WebSocket, role: &'static str) {
    while let Some(Ok(m)) = socket.recv().await {
        let texte = match m {
            Message::Text(t) => t.to_string(),
            Message::Close(_) => break,
            _ => continue,
        };
        let Ok(o) = serde_json::from_str::<Value>(&texte) else { continue };
        if matches!(o["op"].as_str(), Some("d" | "m" | "u")) {
            if let Err(err) = ordre_doigt(&e.s, &o) {
                journal(&format!("websocket : geste perdu ({err})"));
                continue;
            }
            if o["op"] == "d" {
                e.s.noter("touchers", role, 1);
            }
            e.s.maitre.pousser("/hid", &json!({"ordres": [o]}));
        }
    }
    // jamais de doigt resté posé
    if let Some(d) = e.s.doigt() {
        let _ = d.envoyer(Ordre::Lever(None));
    }
}

fn ok() -> Response {
    json_rep(StatusCode::OK, json!({"ok": true}))
}
fn ok_msg(m: impl Into<String>) -> Response {
    json_rep(StatusCode::OK, json!({"ok": true, "message": m.into()}))
}

async fn post(e: &Etat, chemin: &str, c: &Value, role: &str) -> Result<Response> {
    let s = &e.s;
    let volume = chemin == "/bouton" && matches!(c["nom"].as_str(), Some("volumeUp" | "volumeDown"));
    if role != "proprietaire" && (volume || matches!(chemin, "/redemarrer" | "/maitre" | "/preparer")) {
        return Ok(erreur(StatusCode::FORBIDDEN, "réservé au propriétaire"));
    }
    if matches!(chemin, "/hid" | "/bouton" | "/geste" | "/presse" | "/texte" | "/tourner") {
        s.diffuseur.demander(Demande::Reveil);
    }
    let lecture = s.o.lecture_seule;
    match chemin {
        "/hid" => {
            if lecture || s.doigt().is_none() {
                return Ok(erreur(StatusCode::FORBIDDEN, "pas de doigt HID"));
            }
            let ordres = c["ordres"].as_array().cloned().unwrap_or_else(|| vec![c.clone()]);
            let mut poses = 0;
            for o in &ordres {
                if matches!(o["op"].as_str(), Some("d" | "m" | "u")) {
                    if position(o).is_none() && o["op"] != "u" {
                        continue;
                    }
                    ordre_doigt(s, o)?;
                    poses += (o["op"] == "d") as u64;
                }
            }
            s.noter("touchers", role, poses);
            s.maitre.pousser("/hid", &json!({"ordres": ordres}));
            Ok(ok())
        }
        "/clef" => {
            s.diffuseur.demander(Demande::Clef);
            Ok(ok())
        }
        "/cadence" => {
            // la cadence se règle par WDA ; mémorisée pour la session (jauge de l'app)
            use std::sync::atomic::Ordering::Relaxed;
            if let Some(v) = nombre(&c["ips"]).filter(|v| *v >= 1.0) {
                s.ips.store(v.min(60.0) as u32, Relaxed);
            }
            if let Some(v) = nombre(&c["ips_cache"]).filter(|v| *v >= 1.0) {
                s.ips_cache.store(v.min(60.0) as u32, Relaxed);
            }
            let (ips, ips_cache) = (s.ips.load(Relaxed), s.ips_cache.load(Relaxed));
            // appliqué tout de suite à la cadence en cours (pleine ou vignette)
            if s.video_wda()
                && let Err(err) = s.wda.reglages_video(s.cadence_du_moment(), s.o.qualite, s.echelle).await
            {
                journal(&format!("cadence non appliquée : {err:#}"));
            }
            Ok(json_rep(StatusCode::OK, json!({"ips": ips, "ips_cache": ips_cache})))
        }
        "/visible" => {
            s.visible(c["visible"].as_bool().unwrap_or(true), c["page"].as_str().unwrap_or("").to_owned(), c["partie"].as_bool().unwrap_or(false), c["apercu"].as_bool().unwrap_or(false))
                .await;
            Ok(ok())
        }
        "/taille" => Ok(ok()),
        "/diag" => {
            journal(&format!("page : {}", c["texte"].as_str().unwrap_or("").replace(['\n', '\r'], " ").chars().take(1000).collect::<String>()));
            Ok(ok())
        }
        "/note" => {
            note(&s.o.udid, Some(c["note"].as_str().unwrap_or("")));
            Ok(ok_msg("Note enregistrée"))
        }
        "/maitre" => {
            let adresses: Vec<String> =
                c["suiveurs"].as_array().map(|l| l.iter().filter_map(|a| a.as_str()).map(crate::maitre::adresse_session).collect()).unwrap_or_default();
            s.maitre.regler(&adresses);
            Ok(json_rep(StatusCode::OK, json!({"suiveurs": s.maitre.suiveurs()})))
        }
        "/tourner" => {
            if lecture {
                return Ok(erreur(StatusCode::FORBIDDEN, "lecture seule"));
            }
            let d = s.doigt().ok_or_else(|| anyhow::anyhow!("il faut le doigt HID de la session"))?;
            let r = d.tourner(c["sens"].as_str().unwrap_or("gauche")).await?;
            Ok(ok_msg(format!("Orientation : {r}")))
        }
        "/outil" => outil(s, c).await,
        "/depot" => depot(e, c).await,
        "/presse" => {
            if c["sens"] == "vers_ordinateur" {
                let texte = s.doigt().ok_or_else(|| anyhow::anyhow!("il faut le doigt HID de la session"))?.presse_lire().await?;
                crate::presse::ecrire(&texte)?;
                return Ok(ok_msg(format!("Copié de l'iPhone ({} caractères)", texte.chars().count())));
            }
            if !local(e) {
                return Ok(erreur(StatusCode::FORBIDDEN, "presse-papiers de l'ordinateur : seulement en local"));
            }
            if lecture {
                return Ok(erreur(StatusCode::FORBIDDEN, "lecture seule"));
            }
            let texte = crate::presse::lire()?;
            s.doigt().ok_or_else(|| anyhow::anyhow!("il faut le doigt HID de la session"))?.presse_ecrire(&texte).await?;
            Ok(ok_msg(format!("Envoyé à l'iPhone ({} caractères)", texte.chars().count())))
        }
        "/capture" => {
            let png = s.capturer().await?;
            let nom = format!(
                "capture-{}.png",
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
            );
            // Dossier courant d'abord (lancement à la main) ; sous un service (dossier courant « / », non
            // inscriptible), ~/.local/share/scx/captures.
            let mut f = std::env::current_dir().unwrap_or_default().join(&nom);
            if std::fs::write(&f, &png).is_err() {
                let maison = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
                let d = maison.join(".local/share/scx/captures");
                std::fs::create_dir_all(&d)?;
                f = d.join(&nom);
                std::fs::write(&f, &png)?;
            }
            println!("Capture : {}", f.display());
            Ok(json_rep(StatusCode::OK, json!({"ok": true, "fichier": f})))
        }
        _ if lecture => Ok(erreur(StatusCode::FORBIDDEN, "lecture seule")),
        "/relancer" => {
            // refait ce qui peut se bloquer sans rien arrêter : doigt, WDA s'il ne répond plus, image clef
            let _ = s.refaire_doigt().await;
            if s.wda_actif() && !s.wda.pret(Duration::from_secs(3)).await {
                s.relancer_wda().await?;
            }
            if s.video() == "coredevice" {
                // session vidéo de l'iPhone refaite (encodeur bloqué, mosaïque qui ne part pas)
                s.diffuseur.demander(Demande::Relancer);
            }
            s.diffuseur.demander(Demande::Clef);
            Ok(ok_msg("Flux relancé"))
        }
        // bascule de mode vidéo à chaud (la ferme, l'app) : la session et l'iPhone ne bougent pas
        "/video" => {
            let mode = c.get("mode").and_then(|m| m.as_str()).unwrap_or("").to_owned();
            match s.changer_video(&mode).await {
                Ok(m) => Ok(json_rep(StatusCode::OK, json!({"ok": true, "message": m, "video": s.video()}))),
                Err(e) => Ok(erreur(StatusCode::CONFLICT, format!("{e:#}"))),
            }
        }
        "/preparer" if !s.wda_actif() => Ok(erreur(StatusCode::SERVICE_UNAVAILABLE, "Réglages de ferme : il faut WDA (--video wda ou --avec-wda)")),
        "/preparer" => {
            let _occupe = s.occuper();
            let bilan = crate::preparer::preparer_iphone(&s.wda, &s.o.udid).await;
            Ok(json_rep(StatusCode::OK, crate::preparer::reponse(&bilan)))
        }
        "/redemarrer" => Ok(ok_msg(s.redemarrer().await?)),
        "/geste" | "/texte" | "/bouton" => {
            match chemin {
                "/geste" => {
                    let pts: Vec<(f64, f64)> = c["points"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|p| Some((p[0].as_f64()?, p[1].as_f64()?))).collect())
                        .unwrap_or_default();
                    if pts.is_empty() {
                        return Ok(erreur(StatusCode::BAD_REQUEST, "points attendus"));
                    }
                    if let Some(d) = s.doigt() {
                        if pts.len() >= 2 {
                            let ((x1, y1), (x2, y2)) = (pts[0], pts[pts.len() - 1]);
                            d.envoyer(Ordre::Glisser { x1, y1, x2, y2, ms: c["duree"].as_u64().unwrap_or(250) })?;
                        } else {
                            d.envoyer(Ordre::Poser(pts[0].0, pts[0].1))?;
                            tokio::time::sleep(Duration::from_millis(c["duree"].as_u64().unwrap_or(60))).await;
                            d.envoyer(Ordre::Lever(None))?;
                        }
                    } else {
                        if s.wda.taille().is_none() {
                            s.wda.preparer().await?;
                        }
                        let (l, h) = s.wda.taille().unwrap_or((390.0, 844.0));
                        let pts: Vec<(f64, f64)> = pts.iter().map(|(x, y)| ((x * l).round(), (y * h).round())).collect();
                        s.wda.geste(&pts, c["duree"].as_u64().unwrap_or(60)).await?;
                    }
                }
                "/texte" => {
                    let t = c["texte"].as_str().unwrap_or("");
                    match s.doigt() {
                        None => s.wda.taper(&touches_webdriver(t)).await?,
                        Some(d) => {
                            let ignores = d.taper(t).await?;
                            if !ignores.is_empty() {
                                // WDA sait taper ce que le HID ne connaît pas
                                s.wda.taper(&touches_webdriver(&ignores)).await?;
                            }
                        }
                    }
                }
                _ => {
                    let nom = c["nom"].as_str().unwrap_or("");
                    s.bouton(nom).await?;
                    // une demande « Faire confiance à cet ordinateur ? » attend souvent derrière l'écran verrouillé
                    if nom == "deverrouiller" {
                        let s = s.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(2500)).await;
                            if let Err(e) = s.accepter_confiance(false).await {
                                journal(&format!("{e:#}"));
                            }
                        });
                    }
                }
            }
            journal(&format!("{chemin} {}", pour_journal(&c)));
            let quoi = match chemin {
                "/geste" => "touchers",
                "/texte" => "textes",
                _ => "boutons",
            };
            s.noter(quoi, role, 1);
            if chemin == "/bouton" && c["nom"].as_str() == Some("verrouiller") {
                s.toucher.verrouille();
            }
            if !volume {
                s.maitre.pousser(chemin, c); // le son reste réglé iPhone par iPhone
            }
            Ok(ok())
        }
        _ => Ok(erreur(StatusCode::NOT_FOUND, "introuvable")),
    }
}

/// Un nombre JSON, ou un texte qui en est un (« 48.85 »), comme float() dans la V1.
fn nombre(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()).filter(|n: &f64| n.is_finite())
}

/// Les touches spéciales du texte en codes WebDriver, pour WDA (échap, effacer, flèches), comme la V1.
fn touches_webdriver(texte: &str) -> String {
    texte
        .chars()
        .map(|c| match c {
            '\u{1b}' => '\u{e00c}',
            '\u{7f}' => '\u{e017}',
            '\u{1c}' => '\u{e012}',
            '\u{1d}' => '\u{e014}',
            '\u{1e}' => '\u{e013}',
            '\u{1f}' => '\u{e015}',
            c => c,
        })
        .collect()
}

/// Des fichiers de l'ordinateur vers l'iPhone (glissés sur la page) : jamais depuis le réseau, même avec le jeton.
/// Les photos et vidéos vont dans Photos par WDA (le WDA du fork) ; le reste, ou sans ce WDA, est déposé par AFC
/// comme la V1 (/DCIM/100APPLE, /Downloads, ou le dossier de l'app --vers).
async fn depot(e: &Etat, c: &Value) -> Result<Response> {
    let s = &e.s;
    if !local(e) {
        return Ok(erreur(StatusCode::FORBIDDEN, "dépôt de fichiers : seulement en local"));
    }
    if s.o.lecture_seule {
        return Ok(erreur(StatusCode::FORBIDDEN, "lecture seule"));
    }
    let fichiers: Vec<std::path::PathBuf> =
        c["fichiers"].as_array().map(|l| l.iter().take(20).filter_map(|f| f.as_str()).map(Into::into).collect()).unwrap_or_default();
    let (mut medias, mut autres) = (Vec::new(), Vec::new());
    for f in fichiers {
        if s.o.vers.is_none() && crate::photos::medias_a_importer(&[f.to_string_lossy().into_owned()]).is_ok() {
            medias.push(f);
        } else {
            autres.push(f);
        }
    }
    let mut messages = Vec::new();
    if !medias.is_empty() {
        let _occupe = s.occuper();
        match crate::photos::importer_dans_photos(&s.wda, &*s.provider, &medias, |_, m| journal(m)).await {
            Ok(m) => messages.push(m),
            // WDA d'origine : pas d'import dans Photos, dépôt par AFC comme la V1
            Err(err) if format!("{err:#}").contains("WDA du fork") => autres.append(&mut medias),
            Err(err) => return Err(err),
        }
    }
    let mut deposes = Vec::new();
    for f in &autres {
        let distant = crate::photos::deposer(&*s.provider, f, s.o.vers.as_deref()).await?;
        deposes.push(distant.rsplit('/').next().unwrap_or(&distant).to_owned());
    }
    if !deposes.is_empty() {
        messages.push(format!("Déposé sur l'iPhone : {}", deposes.join(", ")));
    }
    if messages.is_empty() {
        return Ok(erreur(StatusCode::BAD_REQUEST, "aucun fichier"));
    }
    Ok(ok_msg(messages.join(" · ")))
}

/// La boîte à outils de l'app : ce qui se pilote sans toucher l'écran
async fn outil(s: &Arc<Session>, c: &Value) -> Result<Response> {
    let op = c["op"].as_str().unwrap_or("");
    if op == "apps" {
        return Ok(json_rep(StatusCode::OK, json!({"ok": true, "apps": outils::apps(&*s.provider).await?})));
    }
    if op == "journal" {
        let depuis = c["depuis"].as_u64().unwrap_or(0);
        let max = c["max"].as_u64().unwrap_or(800) as usize;
        return Ok(json_rep(StatusCode::OK, json!({"ok": true, "journal": crate::journal::lignes(&s.provider, depuis, max)})));
    }
    if op == "icones" {
        let bundles: Vec<String> = c["bundles"].as_array().map(|a| a.iter().filter_map(|b| b.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        return Ok(json_rep(StatusCode::OK, json!({"ok": true, "icones": outils::icones(&*s.provider, &bundles).await?})));
    }
    if s.o.lecture_seule {
        return Ok(erreur(StatusCode::FORBIDDEN, "lecture seule"));
    }
    // Connectivité lue par WDA (sans doigt) ; hors mode wda, WDA est lancé à la demande
    // clic droit « Mettre à jour WDA » : lancé à part, la réponse part tout de suite
    if op == "maj_wda" {
        return Ok(ok_msg(s.maj_wda()?));
    }
    if op == "connectivite" {
        if let Err(e) = s.assurer_wda().await {
            return Ok(erreur(StatusCode::SERVICE_UNAVAILABLE, format!("connectivité : WDA ne démarre pas ({e:#})")));
        }
        return Ok(match crate::connectivite::lire(&s.wda).await {
            Ok(etat) => json_rep(StatusCode::OK, json!({"ok": true, "etat": etat})),
            Err(e) => erreur(StatusCode::CONFLICT, format!("{e:#}")),
        });
    }
    let Some(d) = s.doigt() else {
        return Ok(erreur(StatusCode::SERVICE_UNAVAILABLE, "il faut le doigt HID de la session"));
    };
    match op {
        "presse_lire" => Ok(json_rep(StatusCode::OK, json!({"ok": true, "texte": d.presse_lire().await?}))),
        "presse_ecrire" => {
            let t: String = c["texte"].as_str().unwrap_or("").chars().take(100000).collect();
            d.presse_ecrire(&t).await?;
            Ok(ok_msg(format!("Envoyé à l'iPhone ({} caractères)", t.chars().count())))
        }
        "fermer_app" => {
            let paquet = outils::chemin_app(&*s.provider, c["bundle"].as_str().unwrap_or("")).await?;
            let n = d.fermer_app(&paquet).await?;
            Ok(ok_msg(if n > 0 { "App fermée" } else { "L'app n'était pas ouverte" }))
        }
        "lancer" => {
            s.diffuseur.demander(Demande::Reveil);
            d.app(c["bundle"].as_str().unwrap_or("")).await?;
            Ok(ok_msg("App ouverte"))
        }
        // URL ouverte par une app via CoreDevice (sans WDA) : shortcuts://run-shortcut…, prefs:…
        "ouvrir_url" => {
            let url = c["url"].as_str().unwrap_or("");
            if url.is_empty() || url.len() > 400_000 {
                return Ok(erreur(StatusCode::BAD_REQUEST, "url manquante"));
            }
            let bundle = c["bundle"].as_str().unwrap_or(if url.starts_with("shortcuts:") { "com.apple.shortcuts" } else { "com.apple.Preferences" });
            s.diffuseur.demander(Demande::Reveil);
            d.url(bundle, url).await?;
            Ok(ok())
        }
        // Réglages de connectivité par le raccourci « ios-scrcpy » (Avion, Wi-Fi, données, Bluetooth, économie,
        // partage, VPN) : aucune app ne peut les basculer, les actions de Raccourcis si
        "raccourci" => {
            let cmd = c["commande"].as_str().unwrap_or("");
            if !crate::raccourci::commande_valide(cmd) {
                return Ok(erreur(StatusCode::BAD_REQUEST, "commande inconnue"));
            }
            s.diffuseur.demander(Demande::Reveil);
            match s.raccourci(cmd).await {
                Ok(r) => Ok(json_rep(StatusCode::OK, json!({"ok": true, "resultat": r}))),
                Err(e) => Ok(erreur(StatusCode::CONFLICT, format!("{e:#}"))),
            }
        }
        // raccourci « ios-scrcpy » installé depuis le lien iCloud de l'utilisateur : lancé à part
        "raccourci_installer" => Ok(ok_msg(s.installer_raccourci(c["forcer"].as_bool() == Some(true))?)),
        "raccourci_etat" => Ok(json_rep(StatusCode::OK, s.etat_raccourci())),
        // Wi-Fi de base de la ferme : profil posé par USB puis validé dans Réglages
        "wifi_installer" => Ok(ok_msg(s.installer_wifi(c["forcer"].as_bool() == Some(true))?)),
        // « Faire confiance à cet ordinateur ? » : « Oui », puis le code
        "confiance" => {
            s.diffuseur.demander(Demande::Reveil);
            s.accepter_confiance(true).await?;
            Ok(ok_msg("Confiance accordée"))
        }
        // le code de l'iPhone, tapé seulement si l'écran le demande
        "code" => Ok(ok_msg(s.taper_code().await?)),
        "wifi_etat" => Ok(json_rep(StatusCode::OK, s.etat_wifi())),
        "glisser" => {
            // Volets d'iOS : notifications (haut gauche), Centre de contrôle (haut droit), recherche
            let g = match c["nom"].as_str() {
                Some("notifications") => (0.2, 0.004, 0.2, 0.65),
                // iPhone à bouton home (SE, 8…) : le Centre de contrôle monte du bord bas
                Some("controle") if c["bas"].as_bool() == Some(true) => (0.5, 0.999, 0.5, 0.42),
                Some("controle") => (0.88, 0.004, 0.88, 0.6),
                Some("recherche") => (0.5, 0.35, 0.5, 0.75),
                _ => return Ok(erreur(StatusCode::BAD_REQUEST, "geste inconnu")),
            };
            s.diffuseur.demander(Demande::Reveil);
            d.envoyer(Ordre::Glisser { x1: g.0, y1: g.1, x2: g.2, y2: g.3, ms: 260 })?;
            Ok(ok())
        }
        // Trace de recherche (voir centre_controle.rs) : connectivité par le Centre de contrôle, gardée pour essais
        "centre_controle" => {
            if !s.wda_actif() {
                return Ok(erreur(StatusCode::SERVICE_UNAVAILABLE, "WDA ne tourne pas"));
            }
            s.diffuseur.demander(Demande::Reveil);
            let r = match c["regler"].as_str() {
                Some(cle) => crate::centre_controle::regler(&s.wda, &d, cle, c["allume"].as_bool()).await?,
                None => crate::centre_controle::etat(&s.wda, &d).await?,
            };
            Ok(json_rep(StatusCode::OK, json!({"ok": true, "reseau": r})))
        }
        "texte" => {
            let t: String = c["texte"].as_str().unwrap_or("").chars().take(5000).collect();
            let ignores = d.taper(&t).await?;
            let n = ignores.chars().count();
            let message = if n > 0 { format!("Texte tapé ({n} caractère(s) ignoré(s))") } else { "Texte tapé".into() };
            Ok(json_rep(StatusCode::OK, json!({"ok": true, "message": message, "ignores": n})))
        }
        "tourner" => {
            let r = d.tourner(c["sens"].as_str().unwrap_or("gauche")).await?;
            Ok(ok_msg(format!("Orientation : {r}")))
        }
        "position" => {
            if c["effacer"].as_bool().unwrap_or(false) {
                d.position(None).await?;
                return Ok(ok_msg("Vraie position rétablie"));
            }
            let (Some(lat), Some(lon)) = (nombre(&c["lat"]), nombre(&c["lon"])) else {
                return Ok(erreur(StatusCode::BAD_REQUEST, "lat et lon attendus"));
            };
            if !((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)) {
                return Ok(erreur(StatusCode::BAD_REQUEST, "coordonnées hors limites"));
            }
            d.position(Some((lat, lon))).await?;
            Ok(ok_msg(format!("Position simulée : {lat:.5}, {lon:.5}")))
        }
        _ => Ok(erreur(StatusCode::BAD_REQUEST, "outil inconnu")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn nom_publie_par_la_ferme() {
        use super::est_hote_public;
        assert!(est_hote_public("pc.x.ts.net:9702", "pc.x.ts.net"));
        assert!(est_hote_public("PC.x.ts.net", "pc.x.ts.net"));
        for faux in ["mal.example:9702", "pc.x.ts.net.mal.example:9702", "pc.x.ts.net:x", ""] {
            assert!(!est_hote_public(faux, "pc.x.ts.net"), "{faux}");
        }
        assert!(!est_hote_public("", "") && !est_hote_public("mal.example", ""));
    }

    #[test]
    fn decodage_de_l_adresse() {
        assert_eq!(super::decoder("a%20b+c%C3%A9"), "a b cé");
    }

    #[test]
    fn roles_proprietaire_et_equipe() {
        use super::role_pour;
        assert_eq!(role_pour(None, None, ""), Some("proprietaire"));
        assert_eq!(role_pour(Some("p"), Some("q"), "p"), Some("proprietaire"));
        assert_eq!(role_pour(Some("p"), Some("q"), "q"), Some("equipe"));
        assert_eq!(role_pour(Some("p"), Some("q"), "x"), None);
        assert_eq!(role_pour(Some("p"), None, ""), None);
        assert_eq!(role_pour(Some("p"), Some(""), ""), None, "un jeton d'équipe vide n'ouvre rien");
    }

    #[test]
    fn adresse_locale_quel_que_soit_le_port() {
        for h in ["127.0.0.1:8702", "localhost:64545", "127.0.0.1"] {
            assert!(super::hote_local(h), "{h}");
        }
        for h in ["", "piege.example:8702", "127.0.0.1.piege.example:8702", "127.0.0.1:8702@piege", "192.168.1.30:8702"] {
            assert!(!super::hote_local(h), "{h}");
        }
    }

    #[test]
    fn nombres_et_touches() {
        assert_eq!(super::nombre(&serde_json::json!("48.5")), Some(48.5));
        assert_eq!(super::nombre(&serde_json::json!(2)), Some(2.0));
        assert_eq!(super::nombre(&serde_json::json!("x")), None);
        assert_eq!(super::touches_webdriver("a\u{1b}\u{8}"), "a\u{e00c}\u{8}");
    }

    #[test]
    fn comparaison_en_temps_constant() {
        assert!(super::egal(b"abc", b"abc"));
        assert!(!super::egal(b"abc", b"abd"));
        assert!(!super::egal(b"abc", b"ab"));
    }
}
