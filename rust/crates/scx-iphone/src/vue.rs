//! Les pages de l'app, rendues ici en HTML avec les classes de l'app Mac (crates/scx-app/ui/style.css) : barre
//! latérale « Vue / Machines » (écran large), barre d'onglets en bas (iPhone), en-tête, bandeau, tuiles, panneaux.
//! Les textes sont en français ; ui/langue.js de l'app Mac les traduit avec le même dictionnaire (i18n/en.json).
//! Les icônes sont nommées (data-ic) et dessinées par la page avec ui/icones.js, partagé avec l'app Mac.

use crate::etat::{Charge, Etat, Reseau, genre};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Iphone,
    Reseau,
    Machines,
    Reglages,
}

impl Page {
    pub const TOUTES: [Page; 4] = [Page::Iphone, Page::Reseau, Page::Machines, Page::Reglages];

    pub fn nom(self) -> &'static str {
        match self {
            Page::Iphone => "iphone",
            Page::Reseau => "reseau",
            Page::Machines => "machines",
            Page::Reglages => "reglages",
        }
    }

    pub fn de(nom: &str) -> Option<Page> {
        Page::TOUTES.into_iter().find(|p| p.nom() == nom)
    }
}

/// Ce que la page remplace à chaque rendu : la barre latérale, la barre d'onglets et le contenu.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Rendu {
    pub nav: String,
    pub onglets: String,
    pub page: String,
}

impl Rendu {
    /// L'appel JavaScript qui l'affiche (ui/iphone.js : scx.afficher).
    pub fn script(&self) -> String {
        format!("scx.afficher({})", serde_json::json!({"nav": self.nav, "onglets": self.onglets, "page": self.page}))
    }
}

pub fn esc(s: &str) -> String {
    let mut r = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => r.push_str("&amp;"),
            '<' => r.push_str("&lt;"),
            '>' => r.push_str("&gt;"),
            '"' => r.push_str("&quot;"),
            '\'' => r.push_str("&#39;"),
            _ => r.push(c),
        }
    }
    r
}

/// Une icône au trait (dessinée par la page d'après ui/icones.js).
pub fn ic(nom: &str) -> String {
    format!(r#"<svg class="i" viewBox="0 0 24 24" data-ic="{nom}"></svg>"#)
}

/// Noms commerciaux des iPhones (comme MODELES dans l'app Mac).
pub fn modele(id: &str) -> String {
    const M: &[(&str, &str)] = &[
        ("iPhone12,1", "iPhone 11"), ("iPhone12,3", "iPhone 11 Pro"), ("iPhone12,5", "iPhone 11 Pro Max"),
        ("iPhone12,8", "iPhone SE (2e gén.)"), ("iPhone13,1", "iPhone 12 mini"), ("iPhone13,2", "iPhone 12"),
        ("iPhone13,3", "iPhone 12 Pro"), ("iPhone13,4", "iPhone 12 Pro Max"), ("iPhone14,4", "iPhone 13 mini"),
        ("iPhone14,5", "iPhone 13"), ("iPhone14,2", "iPhone 13 Pro"), ("iPhone14,3", "iPhone 13 Pro Max"),
        ("iPhone14,6", "iPhone SE (3e gén.)"), ("iPhone14,7", "iPhone 14"), ("iPhone14,8", "iPhone 14 Plus"),
        ("iPhone15,2", "iPhone 14 Pro"), ("iPhone15,3", "iPhone 14 Pro Max"), ("iPhone15,4", "iPhone 15"),
        ("iPhone15,5", "iPhone 15 Plus"), ("iPhone16,1", "iPhone 15 Pro"), ("iPhone16,2", "iPhone 15 Pro Max"),
        ("iPhone17,3", "iPhone 16"), ("iPhone17,4", "iPhone 16 Plus"), ("iPhone17,1", "iPhone 16 Pro"),
        ("iPhone17,2", "iPhone 16 Pro Max"), ("iPhone17,5", "iPhone 16e"), ("iPhone18,1", "iPhone 17 Pro"),
        ("iPhone18,2", "iPhone 17 Pro Max"), ("iPhone18,3", "iPhone 17"), ("iPhone18,4", "iPhone Air"),
    ];
    M.iter().find(|(i, _)| *i == id).map(|(_, n)| n.to_string()).unwrap_or_else(|| id.to_string())
}

/// 12,4 Go ; 850 Mo
pub fn taille(mo: u64) -> String {
    if mo < 1024 {
        return format!("{mo} Mo");
    }
    let go = mo as f64 / 1024.0;
    if go >= 100.0 { format!("{go:.0} Go") } else { format!("{go:.1} Go").replace('.', ",") }
}

/// Une taille pour la page : l'unité dans son propre élément, que ui/langue.js traduit seule (Go → GB).
pub fn taille_html(mo: u64) -> String {
    let t = taille(mo);
    let (n, u) = t.rsplit_once(' ').unwrap_or((&t, ""));
    format!("{n} <span>{u}</span>")
}

/// Une durée pour la page : chaque unité dans son élément (j → d).
pub fn duree_html(s: u64) -> String {
    let d = duree(s);
    if !d.starts_with(|c: char| c.is_ascii_digit()) {
        return format!("<span>{}</span>", esc(&d));
    }
    d.split(' ').map(|m| if m.starts_with(|c: char| c.is_ascii_digit()) { m.to_string() } else { format!("<span>{m}</span>") }).collect::<Vec<_>>().join(" ")
}

/// 2 j 4 h ; 5 h 12 min ; 12 min
pub fn duree(s: u64) -> String {
    let (j, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    if j > 0 {
        format!("{j} j {h} h")
    } else if h > 0 {
        format!("{h} h {m} min")
    } else if m > 0 {
        format!("{m} min")
    } else {
        "moins d'une minute".into()
    }
}

/// à l'instant ; il y a 5 min ; il y a 3 h ; il y a 2 j
pub fn il_y_a(quand: u64, maintenant: u64) -> String {
    let s = maintenant.saturating_sub(quand);
    if s < 60 {
        "à l'instant".into()
    } else if s < 3600 {
        format!("il y a {} min", s / 60)
    } else if s < 86_400 {
        format!("il y a {} h", s / 3600)
    } else {
        format!("il y a {} j", s / 86_400)
    }
}

/// La même durée pour un état qui dure encore : « depuis 18 h »
fn depuis(quand: u64, maintenant: u64) -> String {
    let t = il_y_a(quand, maintenant);
    t.strip_prefix("il y a ").map(|d| format!("depuis {d}")).unwrap_or(t)
}

fn tuile(libelle: &str, valeur: &str, ton: &str, jauge: Option<u8>) -> String {
    let j = jauge.map(|p| format!(r#"<div class="jauge"><i style="width:{}%"></i></div>"#, p.min(100))).unwrap_or_default();
    format!(r#"<div class="tuile"><div class="l">{}</div><div class="v {ton}">{}</div>{j}</div>"#, esc(libelle), valeur)
}

fn ligne(libelle: &str, valeur: &str) -> String {
    format!(r#"<div><span>{}</span><span class="d">{}</span></div>"#, esc(libelle), valeur)
}

fn panneau(icone: &str, titre: &str, droite: &str, corps: &str) -> String {
    let d = if droite.is_empty() { String::new() } else { format!(r#"<span class="droite">{droite}</span>"#) };
    format!(r#"<div class="panneau"><div class="t">{}<span>{}</span>{d}</div>{corps}</div>"#, ic(icone), esc(titre))
}

fn entete(titre: &str, sous: &str) -> String {
    format!(r#"<div class="entete"><div><h1>{}</h1><p class="sous">{}</p></div></div>"#, esc(titre), sous)
}

fn pastille(ton: &str, texte: &str) -> String {
    format!(r#"<span class="pastille {ton}">{}</span>"#, esc(texte))
}

/// Le bandeau d'état du pilotage, en tête des pages.
fn bandeau(e: &Etat, maintenant: u64) -> String {
    match e.pilote_par() {
        Some(m) => {
            let depuis = e.pilotage.depuis.map(|d| format!(r#"<span class="voir">{}</span>"#, esc(&depuis(d, maintenant)))).unwrap_or_default();
            format!(r#"<div class="bandeau ok">{}<span>{}</span>{depuis}</div>"#, ic("direct"), esc(&format!("Piloté par {m}")))
        }
        None if e.pilotage.mode_test => format!(r#"<div class="bandeau info">{}<span>WDA démarre…</span></div>"#, ic("sablier")),
        None => format!(
            r#"<div class="bandeau info">{}<span>En attente d'une ferme : elle lance cette app quand elle pilote l'iPhone.</span></div>"#,
            ic("info")
        ),
    }
}

fn texte_charge(c: Charge) -> &'static str {
    match c {
        Charge::Inconnue => "",
        Charge::Debranche => "sur batterie",
        Charge::EnCharge => "en charge",
        Charge::Pleine => "chargée",
    }
}

const THERMIQUE: [(&str, &str); 4] = [("Normale", "ok"), ("Tiède", "warn"), ("Chaude", "bad"), ("Critique", "bad")];

fn page_iphone(e: &Etat, maintenant: u64) -> String {
    let nom_modele = modele(&e.modele);
    let titre = if e.nom.is_empty() { nom_modele.clone() } else { e.nom.clone() };
    let mut h = entete(&titre, &format!("<span>{}</span> · <span>iOS {}</span>", esc(&nom_modele), esc(&e.ios)));
    h += &bandeau(e, maintenant);
    h += r#"<div class="tuiles">"#;
    h += &match e.batterie {
        Some(b) => {
            let ton = if e.charge == Charge::EnCharge || b >= 40 { "ok" } else if b >= 20 { "warn" } else { "bad" };
            tuile("Batterie", &format!("{b} <small>%</small>"), ton, Some(b))
        }
        None => tuile("Batterie", "—", "", None),
    };
    let r = e.reseau();
    h += &tuile("Réseau", &esc(r.texte()), if r == Reseau::Aucun { "bad" } else { "" }, None);
    let vpn = e.vpn();
    h += &tuile("VPN", if vpn.is_empty() { "Inactif" } else { "Actif" }, if vpn.is_empty() { "" } else { "ok" }, None);
    let (thermique, ton) = THERMIQUE[e.thermique.min(3) as usize];
    h += &tuile("Température", thermique, ton, None);
    h += "</div>";

    let mut l = String::new();
    l += &ligne("Modèle", &esc(&nom_modele));
    l += &ligne("iOS", &esc(&e.ios));
    let charge = texte_charge(e.charge);
    if !charge.is_empty() {
        l += &ligne("Alimentation", &esc(charge));
    }
    l += &ligne("Économie d'énergie", if e.economie_energie { "Activée" } else { "Désactivée" });
    if let Some((libre, total)) = e.stockage {
        let p = if total > 0 { (100 * (total - libre.min(total)) / total) as u8 } else { 0 };
        l += &format!(
            r#"<div><span>Stockage</span><span class="d">{}</span></div><div class="jauge-ligne"><div class="jauge"><i style="width:{p}%"></i></div></div>"#,
            format!("{} <span>libres sur</span> {}", taille_html(libre), taille_html(total))
        );
    }
    l += &ligne("Mémoire", &taille_html(e.memoire_mo));
    l += &ligne("Allumé depuis", &duree_html(e.allume_depuis_s));
    l += &ligne("Fuseau horaire", &esc(&e.fuseau));
    l += &ligne("Langue", &esc(&e.langue));
    h += &panneau("tel", "Cet iPhone", "", &format!(r#"<div class="lignes">{l}</div>"#));
    h
}

fn page_reseau(e: &Etat, maintenant: u64) -> String {
    let r = e.reseau();
    let vpn = e.vpn();
    let sous = match (r, vpn.is_empty()) {
        (Reseau::Aucun, _) => "<span>Hors ligne</span>".to_string(),
        (_, true) => format!("<span>{}</span>", esc(r.texte())),
        (_, false) => format!("<span>{}</span> · <span>VPN actif</span>", esc(r.texte())),
    };
    let mut h = entete("Réseau", &sous);
    h += &bandeau(e, maintenant);
    h += r#"<div class="tuiles">"#;
    h += &tuile("Réseau", &esc(r.texte()), if r == Reseau::Aucun { "bad" } else { "ok" }, None);
    h += &tuile("Adresse IP", &format!(r#"<span class="selectionnable petit">{}</span>"#, esc(e.adresse().unwrap_or("—"))), "", None);
    h += &tuile("VPN", if vpn.is_empty() { "Inactif" } else { "Actif" }, if vpn.is_empty() { "" } else { "ok" }, None);
    h += &tuile("Partage de connexion", if e.partage_connexion() { "Activé" } else { "Désactivé" }, "", None);
    h += "</div>";
    let mut l = String::new();
    for (nom, adresses) in &e.interfaces {
        let (icone, quoi) = match genre(nom) {
            "wifi" => ("wifi", "Wi-Fi"),
            "cellulaire" => ("antenne", "Cellulaire"),
            "partage" => ("partage", "Partage de connexion"),
            "tunnel" if vpn.contains(&nom.as_str()) => ("bouclier", "VPN"),
            "tunnel" => ("globe", "Tunnel d'iOS"),
            "filaire" => ("prise", "Filaire"),
            _ => ("globe", "Autre"),
        };
        let a: Vec<String> = adresses.iter().map(|x| esc(x)).collect();
        l += &format!(
            r#"<div>{}<span><b>{}</b> <small class="muet">{}</small></span><span class="d selectionnable">{}</span></div>"#,
            ic(icone),
            esc(quoi),
            esc(nom),
            a.join("<br>")
        );
    }
    if l.is_empty() {
        l = r#"<div class="vide">Aucune interface active</div>"#.into();
    }
    let n = e.interfaces.len();
    h += &panneau("globe", "Interfaces", &format!("{n}"), &format!(r#"<div class="lignes interfaces">{l}</div>"#));
    h
}

fn page_machines(e: &Etat, maintenant: u64) -> String {
    let n = e.machines.len();
    let sous = match n {
        0 => "<span>Aucune ferme n'a encore piloté cet iPhone</span>".to_string(),
        1 => "<span>1 ferme a piloté cet iPhone</span>".to_string(),
        _ => format!("<span>{}</span>", esc(&format!("{n} fermes ont piloté cet iPhone"))),
    };
    let mut h = entete("Machines", &sous);
    h += &bandeau(e, maintenant);
    let pilote = e.pilote_par();
    let mut l = String::new();
    for m in &e.machines {
        let active = pilote == Some(m.nom.as_str());
        let detail = [
            active.then(|| r#"<span class="pilote">Pilote cet iPhone</span>"#.to_string()),
            (!m.version.is_empty()).then(|| esc(&format!("scx {}", m.version))),
            (!active).then(|| format!("<span>{}</span>", esc(&il_y_a(m.derniere, maintenant)))),
        ];
        let detail: Vec<String> = detail.into_iter().flatten().collect();
        // le nom d'une machine peut être long : le détail va dessous, jamais à côté
        l += &format!(
            r#"<div class="ferme"><span class="pt {}"></span><div><b>{}</b><small>{}</small></div></div>"#,
            if active { "ok" } else { "" },
            esc(&m.nom),
            detail.join(" · ")
        );
    }
    if l.is_empty() {
        l = r#"<div class="vide">Branche l'iPhone à une ferme ios-scrcpy : elle apparaîtra ici à son premier pilotage.</div>"#.into();
    }
    h += &panneau("serveur", "Fermes", "", &format!(r#"<div class="lignes">{l}</div>"#));

    let p = &e.pilotage;
    let mut l = String::new();
    l += &ligne("Lancée par", if p.mode_test { "la ferme (XCTest)" } else { "l'écran d'accueil" });
    l += &ligne("WDA", &if p.wda_repond { pastille("ok", "En marche") } else { pastille("neutre", "Arrêté") });
    l += &ligne("Port 8100", if p.wda_repond { "Ouvert" } else { "Fermé" });
    if let Some(v) = &p.version_ferme {
        l += &ligne("Version de la ferme", &esc(v));
    }
    h += &panneau("m_wda", "Pilotage", "", &format!(r#"<div class="lignes">{l}</div>"#));
    h
}

/// Les autorisations d'iOS : leur état, et « Tout autoriser » tant qu'il en reste à demander.
fn panneau_acces(e: &Etat) -> String {
    use crate::etat::EtatAcces::*;
    if e.acces.is_empty() {
        return String::new();
    }
    let mut l = String::new();
    for a in &e.acces {
        let (ton, texte) = match a.etat {
            Autorise => ("ok", "Autorisé"),
            Limite => ("warn", "Limité"),
            Refuse => ("bad", "Refusé"),
            Demande => ("neutre", "Demandé"),
            ADemander | Absent => ("neutre", "À demander"),
        };
        l += &format!(r#"<div><span>{}</span><span class="d">{}</span></div>"#, esc(&a.nom), pastille(ton, texte));
    }
    let combien = |v| e.acces.iter().filter(|a| a.etat == v).count();
    let bouton = if e.acces_en_cours {
        r#"<p class="muet">Réponds aux questions de l'iPhone, l'une après l'autre.</p>"#.to_string()
    } else if combien(ADemander) > 0 {
        format!(r#"<button type="button" class="btn bleu carre" data-action="tout-autoriser">{}<span>Tout autoriser</span></button>"#, ic("bouclier"))
    } else {
        String::new()
    };
    let refus = if combien(Refuse) > 0 {
        r#"<p class="muet">Un accès refusé se change dans les Réglages de l'iPhone.</p>"#
    } else {
        ""
    };
    panneau("bouclier", "Accès de l'app", &format!("{} / {}", combien(Autorise), e.acces.len()), &format!(r#"<div class="lignes">{l}</div>{refus}{bouton}"#))
}

fn page_reglages(e: &Etat) -> String {
    let mut h = entete("Réglages", &format!("<span>ios-scrcpy {}</span>", esc(&e.version)));
    let choix = [("auto", "Automatique"), ("fr", "Français"), ("en", "English")];
    let boutons: String = choix
        .iter()
        .map(|(c, t)| format!(r#"<button type="button" class="btn" data-langue="{c}"{}>{}</button>"#, if *c == "en" { " data-brut" } else { "" }, esc(t)))
        .collect();
    h += &panneau(
        "globe",
        "Langue",
        "",
        &format!(r#"<p class="muet">La langue de l'app. Automatique : celle de l'iPhone.</p><div class="choix-langue">{boutons}</div>"#),
    );
    h += &panneau_acces(e);
    let mut l = String::new();
    l += &ligne("Version", &esc(&e.version));
    if !e.identifiant.is_empty() {
        l += &ligne("Identifiant", &format!(r#"<span class="selectionnable">{}</span>"#, esc(&e.identifiant)));
    }
    h += &panneau(
        "info",
        "À propos",
        "",
        &format!(
            r#"<div class="lignes">{l}</div><p class="muet">Cette app est le pilote de l'iPhone (WebDriverAgent) installé par la ferme ios-scrcpy. Pas besoin de la garder ouverte : la ferme la lance quand elle pilote l'iPhone.</p>"#
        ),
    );
    h += &format!(
        r#"<button type="button" class="btn carre" data-action="reglages-iphone">{}<span>Ouvrir les Réglages de l'iPhone</span></button>"#,
        ic("reglages")
    );
    h
}

/// La barre latérale de l'app Mac (Vue / Machines / Paramètres), affichée quand l'écran est large.
fn nav(e: &Etat, page: Page) -> String {
    let lien = |p: Page, icone: String, texte: &str, n: &str| {
        let n = if n.is_empty() { String::new() } else { format!(r#"<span class="n">{}</span>"#, esc(n)) };
        format!(r#"<a data-page="{}" class="{}">{icone}<span>{}</span>{n}</a>"#, p.nom(), if page == p { "actif" } else { "" }, esc(texte))
    };
    let mut h = r#"<div class="marque">ios-scrcpy</div><h6>Vue</h6>"#.to_string();
    h += &lien(Page::Iphone, ic("tel"), "Cet iPhone", &e.batterie.map(|b| format!("{b} %")).unwrap_or_default());
    h += &lien(Page::Reseau, ic(e.reseau().icone()), "Réseau", e.reseau().texte());
    h += "<h6>Machines</h6>";
    let pilote = e.pilote_par();
    if e.machines.is_empty() {
        h += &lien(Page::Machines, r#"<span class="pt"></span>"#.into(), "Aucune ferme", "");
    }
    for m in &e.machines {
        let pt = if pilote == Some(m.nom.as_str()) { "ok" } else { "" };
        let actif = page == Page::Machines && pilote.is_none_or(|p| p == m.nom);
        h += &format!(
            r#"<a data-page="machines" class="{}"><span class="pt {pt}"></span><span>{}</span></a>"#,
            if actif { "actif" } else { "" },
            esc(&m.nom)
        );
    }
    h += r#"<div class="bas-nav"></div>"#;
    h += &lien(Page::Reglages, ic("reglages"), "Paramètres", "");
    h
}

/// La barre d'onglets en bas de l'écran (comme l'app Mac sur un écran étroit).
fn onglets(e: &Etat, page: Page) -> String {
    let o = |p: Page, icone: &str, texte: &str, badge: &str| {
        let b = if badge.is_empty() { String::new() } else { format!(r#"<i class="badge">{}</i>"#, esc(badge)) };
        format!(r#"<a data-page="{}" class="{}">{}<span>{}</span>{b}</a>"#, p.nom(), if page == p { "actif" } else { "" }, ic(icone), esc(texte))
    };
    let n = if e.machines.is_empty() { String::new() } else { e.machines.len().to_string() };
    o(Page::Iphone, "tel", "iPhone", "") + &o(Page::Reseau, e.reseau().icone(), "Réseau", "") + &o(Page::Machines, "serveur", "Machines", &n) + &o(Page::Reglages, "reglages", "Réglages", "")
}

pub fn rendre(e: &Etat, page: Page, maintenant: u64) -> Rendu {
    let contenu = match page {
        Page::Iphone => page_iphone(e, maintenant),
        Page::Reseau => page_reseau(e, maintenant),
        Page::Machines => page_machines(e, maintenant),
        Page::Reglages => page_reglages(e),
    };
    Rendu { nav: nav(e, page), onglets: onglets(e, page), page: format!(r#"<div class="page-{}">{contenu}</div>"#, page.nom()) }
}

/// Un iPhone d'exemple (essais et aperçu) : piloté par serveur1, Wi-Fi et VPN.
pub fn exemple(maintenant: u64) -> Etat {
    use crate::etat::{Acces, EtatAcces, Pilotage};
    let mut machines = Vec::new();
    crate::machines::noter(&mut machines, Some("serveur2"), Some("2.1.5"), maintenant - 3 * 86_400);
    crate::machines::noter(&mut machines, Some("serveur1"), Some("2.1.7"), maintenant - 240);
    Etat {
        nom: "iPhone de Exemple".into(),
        modele: "iPhone17,1".into(),
        ios: "26.1".into(),
        batterie: Some(82),
        charge: Charge::EnCharge,
        economie_energie: false,
        thermique: 0,
        allume_depuis_s: 3 * 86_400 + 5 * 3600,
        memoire_mo: 8192,
        stockage: Some((48_300, 244_000)),
        fuseau: "Europe/Paris".into(),
        langue: "fr-FR".into(),
        interfaces: [("en0", vec!["192.168.1.42"]), ("pdp_ip0", vec!["10.64.12.7"]), ("utun4", vec!["10.8.0.2"])]
            .into_iter()
            .map(|(n, a)| (n.to_string(), a.into_iter().map(String::from).collect()))
            .collect(),
        vpn_systeme: Some(vec!["en0".into(), "utun4".into()]),
        pilotage: Pilotage { mode_test: true, wda_repond: true, machine: Some("serveur1".into()), version_ferme: Some("2.1.7".into()), depuis: Some(maintenant - 240) },
        machines,
        version: env!("CARGO_PKG_VERSION").into(),
        identifiant: "com.nunosint.iphonecontrol.wda.xctrunner".into(),
        acces: [("Photos", EtatAcces::Autorise), ("Micro", EtatAcces::Refuse), ("Réseau local", EtatAcces::Demande), ("Contacts", EtatAcces::ADemander)]
            .map(|(n, etat)| Acces { nom: n.into(), etat })
            .into(),
        acces_en_cours: false,
    }
}

#[cfg(test)]
mod essais {
    use super::*;
    use crate::machines::Machine;
    const T: u64 = 1_765_000_000;

    fn noms(m: &[Machine]) -> Vec<&str> {
        m.iter().map(|x| x.nom.as_str()).collect()
    }

    #[test]
    fn formats() {
        assert_eq!(taille(850), "850 Mo");
        assert_eq!(taille(12_700), "12,4 Go");
        assert_eq!(taille(244_000), "238 Go");
        assert_eq!(duree(30), "moins d'une minute");
        assert_eq!(duree(12 * 60 + 5), "12 min");
        assert_eq!(duree(5 * 3600 + 12 * 60), "5 h 12 min");
        assert_eq!(duree(2 * 86_400 + 4 * 3600 + 60), "2 j 4 h");
        assert_eq!(taille_html(850), "850 <span>Mo</span>");
        assert_eq!(duree_html(30), "<span>moins d&#39;une minute</span>");
        assert_eq!(duree_html(5 * 3600 + 12 * 60), "5 <span>h</span> 12 <span>min</span>");
        assert_eq!(il_y_a(T - 10, T), "à l'instant");
        assert_eq!(il_y_a(T - 300, T), "il y a 5 min");
        assert_eq!(il_y_a(T - 3 * 3600, T), "il y a 3 h");
        assert_eq!(il_y_a(T - 2 * 86_400, T), "il y a 2 j");
        assert_eq!(depuis(T - 18 * 3600, T), "depuis 18 h");
        assert_eq!(depuis(T - 10, T), "à l'instant");
        assert_eq!(il_y_a(T + 50, T), "à l'instant", "horloge en avance : pas de négatif");
        assert_eq!(modele("iPhone17,1"), "iPhone 16 Pro");
        assert_eq!(modele("iPhone99,9"), "iPhone99,9");
        assert_eq!(esc(r#"<a href="x">L'été & co</a>"#), "&lt;a href=&quot;x&quot;&gt;L&#39;été &amp; co&lt;/a&gt;");
    }

    #[test]
    fn pages_de_l_app_mac() {
        let e = exemple(T);
        for p in Page::TOUTES {
            assert_eq!(Page::de(p.nom()), Some(p));
            let r = rendre(&e, p, T);
            // mêmes classes que l'app Mac
            for c in [r#"class="entete""#, r#"class="panneau""#] {
                assert!(r.page.contains(c), "{p:?} : {c}");
            }
            assert!(r.nav.contains(r#"<div class="marque">ios-scrcpy</div><h6>Vue</h6>"#) && r.nav.contains("<h6>Machines</h6>"));
            assert_eq!(r.onglets.matches("<a ").count(), 4);
            assert_eq!(r.onglets.matches(r#"class="actif""#).count(), 1, "{p:?} : un seul onglet actif");
            assert!(r.onglets.contains(&format!(r#"data-page="{}" class="actif""#, p.nom())));
        }
        assert_eq!(Page::de("inconnue"), None);
        let r = rendre(&e, Page::Iphone, T);
        assert!(r.page.contains(r#"<div class="tuiles">"#) && r.page.matches(r#"<div class="tuile">"#).count() == 4);
        assert!(r.page.contains("<h1>iPhone de Exemple</h1>") && r.page.contains("iPhone 16 Pro"));
        assert!(r.page.contains(r#"<div class="bandeau ok">"#) && r.page.contains("Piloté par serveur1"));
        assert!(r.page.contains(r#"82 <small>%</small>"#) && r.page.contains(r#"<i style="width:82%">"#));
        assert!(r.page.contains("47,2 <span>Go</span> <span>libres sur</span> 238 <span>Go</span>"), "{}", r.page);
        assert!(r.page.contains("3 <span>j</span> 5 <span>h</span>"));
        let m = rendre(&e, Page::Machines, T);
        assert!(m.page.contains(r#"<span class="pt ok"></span><div><b>serveur1</b><small><span class="pilote">Pilote cet iPhone</span> · scx 2.1.7</small></div>"#), "{}", m.page);
        assert!(m.page.contains("scx 2.1.5 · <span>il y a 3 j</span>"));
        assert!(m.nav.contains(r#"<span class="pt ok"></span><span>serveur1</span>"#) && m.nav.contains("<span>serveur2</span>"));
        let mut g = e.clone();
        let r = rendre(&g, Page::Reglages, T).page;
        assert!(r.contains("Tout autoriser") && r.contains("1 / 4") && r.contains("Un accès refusé se change"), "{r}");
        g.acces_en_cours = true;
        assert!(!rendre(&g, Page::Reglages, T).page.contains("Tout autoriser"));
        g.acces.clear();
        assert!(!rendre(&g, Page::Reglages, T).page.contains("Accès de l"));
        let n = rendre(&e, Page::Reseau, T);
        assert!(n.page.contains("<span>Wi-Fi</span> · <span>VPN actif</span>") && n.page.contains("192.168.1.42") && n.page.contains("VPN"));
    }

    #[test]
    fn sans_ferme_ni_reseau() {
        let mut e = exemple(T);
        e.pilotage = Default::default();
        e.machines.clear();
        e.interfaces.clear();
        e.batterie = None;
        e.nom.clear();
        let r = rendre(&e, Page::Iphone, T);
        assert!(r.page.contains("En attente d'une ferme") && r.page.contains("<h1>iPhone 16 Pro</h1>"));
        assert!(r.page.contains(r#"<div class="v bad">Aucun</div>"#));
        let m = rendre(&e, Page::Machines, T);
        assert!(m.page.contains("Aucune ferme n'a encore piloté cet iPhone") && m.nav.contains("Aucune ferme"));
        assert!(!m.onglets.contains("badge"));
        let n = rendre(&e, Page::Reseau, T);
        assert!(n.page.contains("Aucune interface active") && n.page.contains("Hors ligne"));
        // lancée par la ferme, WDA pas encore prêt
        e.pilotage.mode_test = true;
        assert!(rendre(&e, Page::Iphone, T).page.contains("WDA démarre…"));
    }

    #[test]
    fn noms_echappes() {
        let mut e = exemple(T);
        e.nom = "<script>x</script>".into();
        crate::machines::noter(&mut e.machines, Some("a<b"), None, T);
        let r = rendre(&e, Page::Machines, T);
        assert!(!r.nav.contains("a<b") && r.nav.contains("a&lt;b"));
        assert!(!rendre(&e, Page::Iphone, T).page.contains("<script>"));
        assert_eq!(noms(&e.machines)[0], "a<b");
    }

    #[test]
    fn script_pour_la_page() {
        let r = Rendu { nav: "<a>\"x\"</a>".into(), onglets: String::new(), page: "é\n".into() };
        let s = r.script();
        assert!(s.starts_with("scx.afficher({") && s.ends_with("})"));
        let v: serde_json::Value = serde_json::from_str(&s["scx.afficher(".len()..s.len() - 1]).unwrap();
        assert_eq!(v["nav"], "<a>\"x\"</a>");
    }

    /// Toutes les icônes nommées ici existent dans ui/icones.js de l'app Mac.
    #[test]
    fn icones_partagees() {
        let icones = include_str!("../../scx-app/ui/icones.js");
        let e = exemple(T);
        let mut tout = String::new();
        for p in Page::TOUTES {
            let r = rendre(&e, p, T);
            tout += &(r.nav + &r.onglets + &r.page);
        }
        let mut sans = exemple(T);
        sans.pilotage = Default::default();
        sans.interfaces.insert("bridge100".into(), vec!["172.20.10.1".into()]);
        sans.interfaces.insert("en2".into(), vec!["169.254.1.1".into()]);
        sans.interfaces.insert("awdl0".into(), vec!["2a01::1".into()]);
        for p in Page::TOUTES {
            let r = rendre(&sans, p, T);
            tout += &(r.nav + &r.onglets + &r.page);
        }
        tout += &rendre(&Etat { pilotage: crate::etat::Pilotage { mode_test: true, ..Default::default() }, ..Default::default() }, Page::Iphone, T).page;
        let noms: std::collections::BTreeSet<&str> = tout.split(r#"data-ic=""#).skip(1).map(|s| &s[..s.find('"').unwrap()]).collect();
        assert!(noms.len() > 10);
        for n in noms {
            assert!(icones.contains(&format!("\n  {n}: ")) || icones.contains(&format!("\n  \"{n}\": ")), "icône {n} absente de icones.js");
        }
    }
}
