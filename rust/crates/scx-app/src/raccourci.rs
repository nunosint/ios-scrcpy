//! Le raccourci « ios-scrcpy » de l'utilisateur, créé sur son Mac avec son compte iCloud : généré ici (actions
//! officielles de Raccourcis : mode Avion, Wi-Fi, données cellulaires, Bluetooth, économie d'énergie, partage de
//! connexion, VPN, état du réseau), signé par `shortcuts sign`, puis ouvert dans Raccourcis. L'utilisateur l'ajoute
//! et copie son lien iCloud dans l'app : iOS n'importe un raccourci que par un lien iCloud, et chacun a le sien.
//!
//! Le raccourci reçoit une commande en texte (« wifi-non », « etat »…) et répond dans le presse-papiers, que la
//! session relit (crates/scx-session/src/raccourci.rs).

use plist::{Dictionary, Value};
use std::path::{Path, PathBuf};

pub const NOM: &str = "ios-scrcpy";
/// Place d'une variable dans un texte de Raccourcis
const OBJET: &str = "\u{FFFC}";
/// Sortie de l'action Texte qui tient la commande reçue
const COMMANDE: &str = "0D6B1C2E-5C1A-4E55-9C77-5C5C1E0A0001";

/// commande → (action, paramètre)
const REGLAGES: &[(&str, &str, &str)] = &[
    ("avion", "is.workflow.actions.airplanemode.set", "OnValue"),
    ("wifi", "is.workflow.actions.wifi.set", "OnValue"),
    ("donnees", "is.workflow.actions.cellulardata.set", "OnValue"),
    ("bluetooth", "is.workflow.actions.bluetooth.set", "OnValue"),
    ("economie", "is.workflow.actions.lowpowermode.set", "OnValue"),
    ("partage", "is.workflow.actions.personalhotspot.set", "OnValue"),
];

/// lignes de « etat » : (clé, action, paramètres)
fn etat() -> Vec<(&'static str, &'static str, Vec<(&'static str, &'static str)>)> {
    let wifi = |d: &'static str| vec![("WFNetworkDetailsNetwork", "Wi-Fi"), ("WFWiFiDetail", d)];
    let cell = |d: &'static str| vec![("WFNetworkDetailsNetwork", "Cellular"), ("WFCellularDetail", d)];
    let g = "is.workflow.actions.getwifi";
    vec![
        ("wifi_reseau", g, wifi("Network Name")),
        ("wifi_bssid", g, wifi("BSSID")),
        ("wifi_rssi", g, wifi("RSSI")),
        ("wifi_bruit", g, wifi("Noise")),
        ("wifi_canal", g, wifi("Channel Number")),
        ("wifi_norme", g, wifi("Wi-Fi Standard")),
        ("wifi_debit_tx", g, wifi("TX Rate")),
        ("wifi_debit_rx", g, wifi("RX Rate")),
        ("cell_operateur", g, cell("Carrier Name")),
        ("cell_radio", g, cell("Radio Technology")),
        ("cell_barres", g, cell("Number of Signal Bars")),
        ("cell_pays", g, cell("Country Code")),
        ("cell_itinerance", g, cell("Is Roaming Abroad")),
        ("ip_locale", "is.workflow.actions.getipaddress", vec![("WFIPAddressSourceOption", "Local"), ("WFIPAddressTypeOption", "IPv4")]),
        ("ip_publique", "is.workflow.actions.getipaddress", vec![("WFIPAddressSourceOption", "External"), ("WFIPAddressTypeOption", "IPv4")]),
        ("batterie", "is.workflow.actions.getbatterylevel", vec![]),
    ]
}

fn dict(paires: Vec<(&str, Value)>) -> Value {
    Value::Dictionary(paires.into_iter().map(|(k, v)| (k.to_owned(), v)).collect::<Dictionary>())
}
fn s(t: &str) -> Value {
    Value::String(t.to_owned())
}
fn action(ident: &str, params: Vec<(&str, Value)>) -> Value {
    dict(vec![("WFWorkflowActionIdentifier", s(ident)), ("WFWorkflowActionParameters", dict(params))])
}
fn sortie(u: &str, nom: &str) -> Value {
    dict(vec![("OutputUUID", s(u)), ("Type", s("ActionOutput")), ("OutputName", s(nom))])
}

/// Identifiants des actions : uniques dans le raccourci (compteur), au format UUID qu'attend Raccourcis
struct Uuids(u64);
impl Uuids {
    fn suivant(&mut self) -> String {
        self.0 += 1;
        format!("5C0A1B2C-3D4E-4F50-8A61-{:012X}", self.0)
    }
}

enum Morceau<'a> {
    Texte(&'a str),
    Sortie(String),
}

/// Texte de Raccourcis : chaînes et sorties d'actions mêlées (positions en unités UTF-16, comme NSString)
fn texte(morceaux: &[Morceau]) -> Value {
    let mut chaine = String::new();
    let mut pieces = Dictionary::new();
    for m in morceaux {
        match m {
            Morceau::Texte(t) => chaine.push_str(t),
            Morceau::Sortie(u) => {
                pieces.insert(format!("{{{}, 1}}", chaine.encode_utf16().count()), sortie(u, "Résultat"));
                chaine.push_str(OBJET);
            }
        }
    }
    dict(vec![
        ("Value", dict(vec![("string", Value::String(chaine)), ("attachmentsByRange", Value::Dictionary(pieces))])),
        ("WFSerializationType", s("WFTextTokenString")),
    ])
}

/// « Si <commande reçue> est <commande> » : la condition porte sur l'action Texte (sur l'entrée brute, Raccourcis
/// laisse la valeur comparée vide)
fn si(u: &mut Uuids, commande: &str, corps: Vec<Value>) -> Vec<Value> {
    let g = u.suivant();
    let mut v = vec![action(
        "is.workflow.actions.conditional",
        vec![
            ("GroupingIdentifier", s(&g)),
            ("WFControlFlowMode", Value::Integer(0.into())),
            ("WFCondition", Value::Integer(4.into())),
            ("WFConditionalActionString", s(commande)),
            ("WFInput", dict(vec![("Type", s("Variable")), ("Variable", dict(vec![("Value", sortie(COMMANDE, "Texte")), ("WFSerializationType", s("WFTextTokenAttachment"))]))])),
        ],
    )];
    v.extend(corps);
    v.push(action("is.workflow.actions.conditional", vec![("GroupingIdentifier", s(&g)), ("WFControlFlowMode", Value::Integer(2.into()))]));
    v
}

fn copier(u: &mut Uuids, morceaux: &[Morceau]) -> Vec<Value> {
    let id = u.suivant();
    vec![
        action("is.workflow.actions.gettext", vec![("UUID", s(&id)), ("WFTextActionText", texte(morceaux))]),
        action("is.workflow.actions.setclipboard", vec![("WFInput", dict(vec![("Value", sortie(&id, "Texte")), ("WFSerializationType", s("WFTextTokenAttachment"))]))]),
    ]
}

/// Le raccourci, en plist (non signé)
pub fn raccourci() -> Value {
    let mut u = Uuids(0);
    let mut actions = vec![action(
        "is.workflow.actions.gettext",
        vec![
            ("UUID", s(COMMANDE)),
            (
                "WFTextActionText",
                dict(vec![
                    ("Value", dict(vec![("string", s(OBJET)), ("attachmentsByRange", dict(vec![("{0, 1}", dict(vec![("Type", s("ExtensionInput"))]))]))])),
                    ("WFSerializationType", s("WFTextTokenString")),
                ]),
            ),
        ],
    )];
    for (cle, ident, param) in REGLAGES {
        for (mot, valeur) in [("oui", true), ("non", false)] {
            let cmd = format!("{cle}-{mot}");
            let ok = format!("ios-scrcpy:ok:{cmd}");
            let mut corps = vec![action(ident, vec![(param, Value::Boolean(valeur))])];
            corps.extend(copier(&mut u, &[Morceau::Texte(&ok)]));
            actions.extend(si(&mut u, &cmd, corps));
        }
    }
    for (mot, op) in [("connecter", "Connect"), ("deconnecter", "Disconnect")] {
        let cmd = format!("vpn-{mot}");
        let ok = format!("ios-scrcpy:ok:{cmd}");
        let mut corps = vec![action("is.workflow.actions.vpn.set", vec![("WFVPNOperation", s(op))])];
        corps.extend(copier(&mut u, &[Morceau::Texte(&ok)]));
        actions.extend(si(&mut u, &cmd, corps));
    }
    // état : une ligne « clé=valeur » par mesure
    let mut corps = vec![];
    let lignes: Vec<(String, String)> = etat()
        .into_iter()
        .map(|(cle, ident, params)| {
            let id = u.suivant();
            let mut p = vec![("UUID", s(&id))];
            p.extend(params.into_iter().map(|(k, v)| (k, s(v))));
            corps.push(action(ident, p));
            (format!("{cle}="), id)
        })
        .collect();
    let mut morceaux = vec![Morceau::Texte("ios-scrcpy:etat\n")];
    for (cle, id) in &lignes {
        morceaux.push(Morceau::Texte(cle));
        morceaux.push(Morceau::Sortie(id.clone()));
        morceaux.push(Morceau::Texte("\n"));
    }
    corps.extend(copier(&mut u, &morceaux));
    actions.extend(si(&mut u, "etat", corps));
    // « Rien » pour finir : sinon iOS demande « Autoriser à produire 1 élément texte ? » à chaque lancement par URL
    actions.push(action("is.workflow.actions.nothing", vec![]));
    dict(vec![
        ("WFWorkflowMinimumClientVersion", Value::Integer(900.into())),
        ("WFWorkflowMinimumClientVersionString", s("900")),
        ("WFWorkflowClientVersion", s("4018.0.4")),
        ("WFWorkflowIcon", dict(vec![("WFWorkflowIconStartColor", Value::Integer(463140863.into())), ("WFWorkflowIconGlyphNumber", Value::Integer(59446.into()))])),
        ("WFWorkflowInputContentItemClasses", Value::Array(vec![s("WFStringContentItem")])),
        ("WFWorkflowHasShortcutInputVariables", Value::Boolean(true)),
        ("WFWorkflowOutputContentItemClasses", Value::Array(vec![])),
        ("WFWorkflowTypes", Value::Array(vec![])),
        ("WFWorkflowImportQuestions", Value::Array(vec![])),
        ("WFWorkflowActions", Value::Array(actions)),
    ])
}

/// Écrit le raccourci, le signe avec le compte iCloud de ce Mac (`shortcuts sign --mode anyone`) et l'ouvre dans
/// Raccourcis. Rend le chemin du fichier signé.
pub fn creer(dossier: &Path) -> Result<PathBuf, String> {
    if !cfg!(target_os = "macos") {
        return Err("créer le raccourci demande un Mac (app Raccourcis) ; ici, colle le lien iCloud d'un raccourci déjà créé".into());
    }
    std::fs::create_dir_all(dossier).map_err(|e| e.to_string())?;
    let brut = dossier.join(format!("{NOM}-non-signe.shortcut"));
    let signe = dossier.join(format!("{NOM}.shortcut"));
    raccourci().to_file_binary(&brut).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&signe);
    let r = crate::poste::cmd_sync("shortcuts")
        .args(["sign", "--mode", "anyone", "--input"])
        .arg(&brut)
        .arg("--output")
        .arg(&signe)
        .output()
        .map_err(|e| format!("Raccourcis introuvable sur ce Mac : {e}"))?;
    if !r.status.success() || !signe.exists() {
        let detail = String::from_utf8_lossy(if r.stderr.is_empty() { &r.stdout } else { &r.stderr }).trim().to_owned();
        return Err(format!("signature du raccourci refusée ({detail}). Ce Mac doit être connecté à un compte iCloud (Réglages Système › ton nom)."));
    }
    crate::poste::cmd_sync("open").arg(&signe).status().map_err(|e| e.to_string())?;
    Ok(signe)
}

/// Lien iCloud d'un raccourci (« Copier le lien iCloud »), nettoyé : None s'il n'en est pas un
pub fn lien(texte: &str) -> Option<String> {
    let t = texte.trim().trim_end_matches('/');
    let id = t.strip_prefix("https://www.icloud.com/shortcuts/")?;
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| t.to_owned())
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn raccourci_complet() {
        let v = raccourci();
        let actions = v.as_dictionary().unwrap()["WFWorkflowActions"].as_array().unwrap();
        let ids: Vec<&str> = actions.iter().map(|a| a.as_dictionary().unwrap()["WFWorkflowActionIdentifier"].as_string().unwrap()).collect();
        for r in ["airplanemode", "wifi", "cellulardata", "bluetooth", "lowpowermode", "personalhotspot"] {
            assert_eq!(ids.iter().filter(|i| **i == format!("is.workflow.actions.{r}.set")).count(), 2, "{r} oui et non");
        }
        assert_eq!(ids.iter().filter(|i| **i == "is.workflow.actions.vpn.set").count(), 2);
        assert_eq!(*ids.last().unwrap(), "is.workflow.actions.nothing");
        // 6 réglages × 2 + 2 VPN + état : un « si » ouvert et fermé chacun
        assert_eq!(ids.iter().filter(|i| **i == "is.workflow.actions.conditional").count(), 15 * 2);
        let mut octets = vec![];
        plist::to_writer_binary(&mut octets, &v).unwrap();
        assert!(octets.starts_with(b"bplist00"));
    }

    #[test]
    fn texte_avec_sorties_en_utf16() {
        let t = texte(&[Morceau::Texte("é="), Morceau::Sortie("U".into()), Morceau::Texte("\n")]);
        let v = t.as_dictionary().unwrap()["Value"].as_dictionary().unwrap();
        assert_eq!(v["string"].as_string().unwrap(), "é=\u{FFFC}\n");
        assert!(v["attachmentsByRange"].as_dictionary().unwrap().contains_key("{2, 1}"));
    }

    #[test]
    fn liens() {
        assert_eq!(lien(" https://www.icloud.com/shortcuts/0123456789abcdef0123456789abcdef/ ").as_deref(), Some("https://www.icloud.com/shortcuts/0123456789abcdef0123456789abcdef"));
        assert!(lien("https://www.icloud.com/shortcuts/0123").is_none());
        assert!(lien("https://example.com/shortcuts/0123456789abcdef0123456789abcdef").is_none());
    }
}

#[cfg(test)]
mod comparaison {
    /// SCX_RACCOURCI_SORTIE=fichier cargo test -p scx-app ecrire_le_raccourci -- --ignored : écrit le raccourci non signé
    #[test]
    #[ignore]
    fn ecrire_le_raccourci() {
        let f = std::env::var("SCX_RACCOURCI_SORTIE").unwrap();
        super::raccourci().to_file_binary(f).unwrap();
    }
}
