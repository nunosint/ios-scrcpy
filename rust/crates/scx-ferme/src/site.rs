//! Version web de l'app : la ferme sert l'interface de l'app (mêmes fichiers) sous /app/. Dans un navigateur,
//! web.js remplace les commandes de l'app par l'API de la ferme (même adresse, jeton gardé par la page).

use std::sync::OnceLock;

const INDEX: &str = include_str!("../../scx-app/ui/index.html");
const FICHIERS: &[(&str, &str, &str)] = &[
    ("app.js", "text/javascript", include_str!("../../scx-app/ui/app.js")),
    ("icones.js", "text/javascript", include_str!("../../scx-app/ui/icones.js")),
    ("style.css", "text/css", include_str!("../../scx-app/ui/style.css")),
    ("langue.js", "text/javascript", include_str!("../../scx-app/ui/langue.js")),
    ("langue-en.js", "text/javascript", include_str!("../../scx-app/ui/langue-en.js")),
    ("tutoriels.js", "text/javascript", include_str!("../../scx-app/ui/tutoriels.js")),
    ("web.js", "text/javascript", include_str!("../../scx-app/ui/web.js")),
];

/// index.html de l'app avec web.js chargé avant tout le reste
fn index() -> &'static str {
    static I: OnceLock<String> = OnceLock::new();
    I.get_or_init(|| INDEX.replacen("<script src=\"langue-en.js\">", "<script src=\"web.js\"></script>\n<script src=\"langue-en.js\">", 1))
}

fn reponse_http(code: &str, entetes: &str, type_: &str, corps: &[u8]) -> Vec<u8> {
    let mut r = format!(
        "HTTP/1.1 {code}\r\nContent-Type: {type_}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-cache\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n{entetes}Connection: close\r\n\r\n",
        corps.len()
    )
    .into_bytes();
    r.extend_from_slice(corps);
    r
}

/// Réponse HTTP complète pour une page du site, ou rien si le chemin n'en est pas une.
pub fn reponse(chemin: &str) -> Option<Vec<u8>> {
    match chemin {
        // le navigateur la demande sans jeton : pas d'icône (au lieu d'un refus 403 dans la console)
        "/favicon.ico" => Some(reponse_http("204 No Content", "", "text/plain", b"")),
        "/app" => Some(reponse_http("301 Moved Permanently", "Location: /app/\r\n", "text/plain", b"")),
        "/app/" | "/app/index.html" => Some(reponse_http("200 OK", "", "text/html", index().as_bytes())),
        _ => {
            let nom = chemin.strip_prefix("/app/")?;
            FICHIERS.iter().find(|(n, ..)| *n == nom).map(|(_, type_, contenu)| reponse_http("200 OK", "", type_, contenu.as_bytes()))
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pages_du_site() {
        let page = String::from_utf8(super::reponse("/app/").unwrap()).unwrap();
        assert!(page.starts_with("HTTP/1.1 200 OK"));
        assert!(page.contains("<script src=\"web.js\"></script>\n<script src=\"langue-en.js\">"), "web.js avant l'app");
        assert!(String::from_utf8(super::reponse("/app").unwrap()).unwrap().contains("Location: /app/"));
        assert!(String::from_utf8(super::reponse("/app/app.js").unwrap()).unwrap().contains("text/javascript"));
        assert!(super::reponse("/app/../ferme.json").is_none());
        assert!(super::reponse("/api/ferme").is_none());
    }
}
