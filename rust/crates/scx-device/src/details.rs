//! Ce qu'on peut dire d'un iPhone d'après lockdown et son UDID : couleur, puce, stockage, région de vente,
//! neuf ou reconditionné, date de fabrication (anciens numéros de série).

use serde::Serialize;

#[derive(Debug, Default, Clone, Serialize, PartialEq)]
pub struct Details {
    /// « Bleu », ou vide si le code n'est pas connu
    pub couleur: String,
    /// pastille : « #1f4e79 »
    pub couleur_hex: String,
    /// valeur brute de DeviceEnclosureColor (sinon DeviceColor)
    pub couleur_code: String,
    /// « A14 Bionic », d'après l'UDID (00008101-… : puce 8101)
    pub puce: String,
    pub ecid: String,
    pub stockage_go: Option<u64>,
    /// « MGE33ZD/A »
    pub reference: String,
    pub region: String,
    /// neuf, reconditionné par Apple, remplacement (échange SAV), gravé
    pub vente: String,
    pub serie: String,
    /// « ≈ mai 2020 » : seulement les numéros de série à 12 caractères (jusqu'à 2021)
    pub fabrication: String,
}

pub struct Brut<'a> {
    pub modele: &'a str,
    pub udid: &'a str,
    pub couleur_boitier: &'a str,
    pub couleur_avant: &'a str,
    pub numero_modele: &'a str,
    pub region: &'a str,
    pub serie: &'a str,
    pub disque_octets: Option<u64>,
}

pub fn decrire(b: &Brut) -> Details {
    let (puce, annee_puce) = puce(b.udid);
    let code = if b.couleur_boitier.is_empty() { b.couleur_avant } else { b.couleur_boitier };
    let (couleur, couleur_hex) = couleur(b.modele, code);
    Details {
        couleur,
        couleur_hex,
        couleur_code: code.to_owned(),
        puce: puce.to_owned(),
        ecid: b.udid.split_once('-').map(|(_, e)| e.to_owned()).unwrap_or_default(),
        stockage_go: b.disque_octets.map(taille_commerciale),
        reference: format!("{}{}", b.numero_modele, b.region),
        region: region(b.region).to_owned(),
        vente: vente(b.numero_modele).to_owned(),
        serie: b.serie.to_owned(),
        fabrication: fabrication(b.serie, annee_puce),
    }
}

/// 00008101-001E11060C08001E : la puce est 8101. Les UDID à 40 caractères (avant 2018) n'en disent rien.
fn puce(udid: &str) -> (&'static str, u32) {
    let id = udid.split_once('-').map(|(p, _)| p.trim_start_matches('0')).unwrap_or("");
    match id {
        "7000" | "7001" => ("A8", 2014),
        "8000" | "8003" => ("A9", 2015),
        "8010" => ("A10 Fusion", 2016),
        "8015" => ("A11 Bionic", 2017),
        "8020" => ("A12 Bionic", 2018),
        "8030" => ("A13 Bionic", 2019),
        "8101" => ("A14 Bionic", 2020),
        "8110" => ("A15 Bionic", 2021),
        "8120" => ("A16 Bionic", 2022),
        "8130" => ("A17 Pro", 2023),
        "8140" => ("A18", 2024),
        "8150" => ("A18 Pro", 2024),
        _ => ("", 0),
    }
}

/// 118 Go de disque formaté : vendu « 128 Go »
fn taille_commerciale(octets: u64) -> u64 {
    let go = octets as f64 / 1e9;
    [16, 32, 64, 128, 256, 512, 1024, 2048].into_iter().find(|&t| go <= t as f64).unwrap_or(go.round() as u64)
}

fn region(r: &str) -> &'static str {
    match r {
        "LL/A" => "États-Unis",
        "B/A" => "Royaume-Uni, Irlande",
        "NF/A" => "France, Belgique, Luxembourg",
        "ZD/A" => "Europe (France, Allemagne, Belgique, Pays-Bas…)",
        "DN/A" => "Allemagne, Autriche, Pays-Bas",
        "QL/A" => "Italie, Espagne, Portugal",
        "T/A" => "Italie",
        "Y/A" => "Espagne",
        "FD/A" => "Suisse, Autriche, Liechtenstein",
        "C/A" => "Canada",
        "CL/A" => "Canada",
        "X/A" => "Australie, Nouvelle-Zélande",
        "J/A" => "Japon",
        "KH/A" => "Corée du Sud",
        "CH/A" => "Chine",
        "ZA/A" => "Singapour",
        "ZP/A" => "Hong Kong, Macao",
        "TA/A" => "Taïwan",
        "HN/A" => "Inde",
        "AE/A" => "Émirats arabes unis",
        "AH/A" => "Moyen-Orient",
        "RU/A" => "Russie",
        "TU/A" => "Turquie",
        "BR/A" => "Brésil",
        "E/A" | "LZ/A" => "Mexique, Amérique latine",
        "PL/A" => "Pologne",
        _ => "",
    }
}

/// Première lettre de la référence : M neuf, F reconditionné par Apple, N remplacement SAV, P gravé
fn vente(numero: &str) -> &'static str {
    match numero.chars().next() {
        Some('M') => "neuf",
        Some('F') => "reconditionné par Apple",
        Some('N') => "remplacement (échange Apple)",
        Some('P') => "gravé à la commande",
        _ => "",
    }
}

/// Numéro de série à 12 caractères : 4e = semestre (deux lettres par an), 5e = semaine dans le semestre.
/// Les lettres reviennent tous les 10 ans : l'année de la puce tranche.
fn fabrication(serie: &str, annee_puce: u32) -> String {
    let c: Vec<char> = serie.chars().collect();
    if c.len() != 12 {
        return String::new();
    }
    const SEMESTRES: &str = "CDFGHJKLMNPQRSTVWXYZ";
    const SEMAINES: &str = "123456789CDFGHJKLMNPQRTVWXY";
    let (Some(s), Some(w)) = (SEMESTRES.find(c[3]), SEMAINES.find(c[4])) else { return String::new() };
    let mut annee = 2010 + (s / 2) as u32;
    while annee_puce > 0 && annee + 1 < annee_puce {
        annee += 10;
    }
    let semaine = w as u32 + 1 + if s % 2 == 1 { 26 } else { 0 };
    const MOIS: [&str; 12] = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"];
    let mois = (((semaine.saturating_sub(1)) * 7 + 3) / 31).min(11) as usize;
    format!("≈ {} {annee} (semaine {semaine})", MOIS[mois])
}

/// Couleur du boîtier. Code hexadécimal (anciens modèles) : la pastille telle quelle. Numéro (récents) : la
/// teinte de ce modèle dans l'ordre des coloris d'Apple.
fn couleur(modele: &str, code: &str) -> (String, String) {
    if let Some(hex) = code.strip_prefix('#') {
        let hex = format!("#{}", hex.to_lowercase());
        return (nom_hex(&hex).to_owned(), hex);
    }
    let Ok(n) = code.parse::<usize>() else { return (String::new(), String::new()) };
    let teintes: &[&str] = match modele {
        "iPhone12,8" => &["Noir", "Blanc", "(PRODUCT)RED"],
        "iPhone14,6" => &["Minuit", "Lumière stellaire", "(PRODUCT)RED"],
        "iPhone11,8" => &["Noir", "Blanc", "Bleu", "Jaune", "Corail", "(PRODUCT)RED"],
        "iPhone12,1" => &["Noir", "Vert", "Jaune", "Mauve", "(PRODUCT)RED", "Blanc"],
        "iPhone13,1" | "iPhone13,2" => &["Noir", "Blanc", "(PRODUCT)RED", "Vert", "Bleu", "Mauve"],
        "iPhone13,3" | "iPhone13,4" => &["Graphite", "Argent", "Or", "Bleu Pacifique"],
        "iPhone14,4" | "iPhone14,5" => &["Minuit", "Lumière stellaire", "Bleu", "Rose", "(PRODUCT)RED", "Vert"],
        "iPhone14,2" | "iPhone14,3" => &["Graphite", "Or", "Argent", "Bleu Alpin", "Vert Alpin"],
        "iPhone14,7" | "iPhone14,8" => &["Minuit", "Lumière stellaire", "Mauve", "Bleu", "(PRODUCT)RED", "Jaune"],
        "iPhone15,4" | "iPhone15,5" => &["Noir", "Bleu", "Vert", "Jaune", "Rose"],
        _ => &[],
    };
    match n.checked_sub(1).and_then(|i| teintes.get(i)) {
        Some(nom) => ((*nom).to_owned(), hex_de(nom).to_owned()),
        None => (String::new(), String::new()),
    }
}

fn hex_de(nom: &str) -> &'static str {
    match nom {
        "Noir" => "#1f2020",
        "Blanc" => "#f4f4f0",
        "(PRODUCT)RED" => "#ba0c2e",
        "Vert" => "#d8efd5",
        "Bleu" => "#2f4f7c",
        "Mauve" => "#b7afe6",
        "Jaune" => "#f9e479",
        "Corail" => "#ee7762",
        "Rose" => "#f9d4dc",
        "Minuit" => "#232a31",
        "Lumière stellaire" => "#f9f3ee",
        "Graphite" => "#54524f",
        "Argent" => "#e3e4e5",
        "Or" => "#f9e5c9",
        "Bleu Pacifique" => "#2f4452",
        "Bleu Alpin" => "#9bb5ce",
        "Vert Alpin" => "#576856",
        _ => "",
    }
}

fn nom_hex(hex: &str) -> &'static str {
    match hex {
        "#e1e4e3" | "#e4e7e8" | "#dadcdb" => "Argent",
        "#e1ccb5" | "#e1ccb7" | "#d4c5b3" | "#f5e3cf" => "Or",
        "#e4c1b9" | "#e2bfb5" => "Or rose",
        "#272728" | "#3b3b3c" | "#262529" | "#99989b" | "#b4b5b9" => "Gris sidéral",
        "#1f2020" | "#000000" => "Noir",
        _ => "",
    }
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn puce_et_stockage() {
        let d = decrire(&Brut {
            modele: "iPhone13,1",
            udid: "00008101-001E11060C08001E",
            couleur_boitier: "5",
            couleur_avant: "1",
            numero_modele: "MGE33",
            region: "ZD/A",
            serie: "F17DQ0ABC123",
            disque_octets: Some(118_000_000_000),
        });
        assert_eq!(d.puce, "A14 Bionic");
        assert_eq!(d.ecid, "001E11060C08001E");
        assert_eq!(d.stockage_go, Some(128));
        assert_eq!(d.couleur, "Bleu");
        assert_eq!(d.vente, "neuf");
        assert!(d.region.starts_with("Europe"));
        // D = 2e semestre 2010 → 2020 avec une A14 ; Q = 22e semaine + 26
        assert!(d.fabrication.contains("2020"), "{}", d.fabrication);
    }
}
